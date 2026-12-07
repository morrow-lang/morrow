# Morrow for Go

Package `morrow` wraps the Morrow C ABI (`c/include/morrow.h`) with cgo. Each handle type (`Sources`, `Program`, `Diagnostics`, `Linker`, `Instance`, `VM`, `Value`) owns its C handle and frees it with `Close()`.

## Run the tests

Build the Rust static library first, then run the Go tests from this directory:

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

## Ownership rules

- `Push`, `InsertInt`, `InsertStr`, `Record`, and `Variant` consume the values you pass in, even when they fail. Do not `Close()` those values afterwards.
- `ValueRef` is a borrowed view. It stays valid until the owning `Value` is closed or changed.
- A host function returns an owned `*Value`, and Morrow takes it. If the function returns an error or panics, the call traps with `HostError` and the error text becomes the trap message.
- Each bound Go function is kept in a `runtime/cgo.Handle`. Morrow deletes the handle once the linker and every instance that uses the binding are closed.
- Calling `VM.Call` from a host function on the same VM returns an error wrapping `ErrReentrant`.
- Handles are not safe for concurrent use. Use one `VM` per goroutine.
