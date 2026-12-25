# Morrow for Go

Package `morrow` wraps the Morrow C ABI (`c/include/morrow.h`) with cgo. Each handle type (`Sources`, `Program`, `Diagnostics`, `Linker`, `Instance`, `VM`, `Value`) owns its C handle and frees it with `Close()`.

The experimental [embedded package](embedded/README.md) needs no cgo, C compiler or library. It compiles and runs scripts on Linux and macOS, but has no replay, stepping or strict configuration yet.

## Use the Go module in another project

The downloaded Go module contains the bindings. You also need the matching C header (`morrow.h`) and static library (`libmorrow_ffi.a`). Download and unpack the matching archive from [GitHub Releases](https://github.com/morrow-lang/morrow/releases/latest) (which bundles `include/morrow.h` and `lib/libmorrow_ffi.a`), replace `/path/to/morrow-release` with the unpacked directory, and run:

```sh
export CGO_CFLAGS=-I/path/to/morrow-release/include
export CGO_LDFLAGS=/path/to/morrow-release/lib/libmorrow_ffi.a
export GOFLAGS=-tags=morrow_external
go get github.com/morrow-lang/morrow/go@v1.6.0
go build ./...
```

To link against a local Morrow checkout instead, run `cargo build --release -p morrow-ffi` in that checkout and point `CGO_CFLAGS` to `c/include` and `CGO_LDFLAGS` to `target/release/libmorrow_ffi.a`.

## Run the tests

From the root of a Morrow checkout, run

```sh
cargo build -p morrow-ffi
cd go
go test -v ./...
```

The package links `../target/debug/libmorrow_ffi.a` by default. To link another build, use the `morrow_external` build tag and pass the library through `CGO_LDFLAGS`:

```sh
CGO_LDFLAGS="$PWD/../target/release/libmorrow_ffi.a" go test -tags morrow_external ./...
```

## Example

```go
linker := morrow.NewLinker()
defer linker.Close()
err := linker.Bind("zdeck.git_branches", func(call *morrow.Call, args []morrow.ValueRef) (*morrow.Value, error) {
    cwd, err := args[0].Str()
    if err != nil {
        return nil, err
    }
    if err := call.ChargeFuel(10); err != nil {
        return nil, err
    }
    list := morrow.NewList()
    _ = list.Push(morrow.MustString("main"))
    _ = cwd
    return list, nil
})

instance, err := linker.Instantiate(program)
defer instance.Close()
vm := morrow.NewVM()
defer vm.Close()

result, stats, err := vm.Call(instance, "complete", []morrow.ValueRef{ctx.Ref()}, &morrow.DefaultLimits)
var trap *morrow.Trap
if errors.As(err, &trap) {
    fmt.Println(trap.Kind, trap.JSON)
}
```

## Stepped runs and deferred host calls

A stepped run executes a plugin in small fuel slices, so a host can share a thread with a UI loop. An extern declared with `Linker.Defer` has no Go callback. When the plugin calls it, `Resume` returns `StepHostCall`, and the host answers from plain Go code. cgo never calls back into Go.

```go
_ = linker.Defer("zdeck.git_branches")
instance, _ := linker.Instantiate(program)

_ = vm.Start(instance, "complete", []morrow.ValueRef{ctx.Ref()}, &morrow.DefaultLimits)
for {
    kind, result, stats, err := vm.Resume(1_000) // run about 1,000 fuel, then return
    if err != nil {
        return err // a *morrow.Trap ends the run
    }
    switch kind {
    case morrow.StepYielded:
        continue // draw a frame, then resume
    case morrow.StepHostCall:
        name, args, _ := vm.PendingCall() // for example "zdeck.git_branches"
        reply := answer(name, args)       // any Go code, on any goroutine
        _ = vm.Provide(reply, 0)          // the second argument is extra fuel to charge
    case morrow.StepDone:
        defer result.Close()
        fmt.Println(result.Ref(), stats.FuelUsed)
        return nil
    }
}
```

A sliced run uses exactly the same fuel and peak memory as `VM.Call`. `VM.Cancel` abandons a run at any point. `ProvideError` fails the pending call with a `HostError` trap.

## Capability manifests

`Program.Reaches("complete")` lists every extern an export can call through any call path, before the plugin runs. `Program.SchemaJSON()` returns a JSON manifest of all exports (with their `may_call` lists), externs, and types, plus the SHA-256 of the bytecode.

## Strict configuration

`Config` composes ordered JSON layers into the typed arguments of a pure export, then runs it under your limits. Build the library with `cargo build -p morrow-ffi --features config` and your Go code with `-tags morrow_config`:

```sh
cd go && go test -tags morrow_config ./...
```

See [Strict configuration from C, Python, Go and Zig](../docs/configuration-bindings.md).

## Ownership rules

- `Push`, `InsertInt`, `InsertStr`, `Record`, and `Variant` consume the values you pass in, even when they fail. Do not `Close()` those values afterwards.
- `ValueRef` is a borrowed view. It stays valid until the owning `Value` is closed or changed.
- A host function returns an owned `*Value`, and Morrow takes it. If the function returns an error or panics, the call traps with `HostError` and the error text becomes the trap message.
- Each bound Go function is kept in a `runtime/cgo.Handle`. Morrow deletes the handle once the linker and every instance that uses the binding are closed.
- `Provide` consumes its reply value, even when it fails.
- The arguments from `PendingCall` are borrowed. They stay valid until the next `Provide`, `ProvideError`, `Cancel`, or `Close`.
- Calling `VM.Call` from a host function on the same VM returns an error wrapping `ErrReentrant`. So does starting a second run while one is suspended.
- Handles are not safe for concurrent use. Use one `VM` per goroutine.
