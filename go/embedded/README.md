# Morrow for Go without cgo

This package runs Morrow in a Go program with `CGO_ENABLED=0`. You need no C compiler, Rust toolchain or separate library. It is experimental, so its API may change in any release.

It supports Linux and macOS on amd64 and arm64. On other systems, use the [cgo package](../README.md).

## Install

```sh
go get github.com/morrow-lang/morrow/go/embedded@latest
```

Morrow 1.6.0 is version 0.6.0 of this module, and later releases follow the same pattern.

## Example

```go
program, err := morrow.Compile("main", map[string]string{"main": `
pub fn complete(prefix: String) -> List<String> {
    let words = ["map", "match", "max", "print"]
    words.filter(|word| word.starts_with(prefix))
}`})
if err != nil {
    log.Fatal(err) // a *morrow.CompileError lists the problems
}
defer program.Close()

result, err := program.Call(ctx, "complete", []morrow.Value{"ma"}, nil, morrow.DefaultLimits)
var trap *morrow.Trap
if errors.As(err, &trap) {
    log.Fatal(trap.Kind, trap.JSON)
}
fmt.Println(result.Value, result.Stats.FuelUsed) // [map match max] and the fuel used
```

A program is safe for concurrent use, and its calls run in parallel. Cancel `ctx` to stop a call early. A script can only call the Go functions you pass in:

```go
hosts := map[string]morrow.HostFunc{
    "git.branches": func(ctx context.Context, args []morrow.Value) (morrow.Value, uint64, error) {
        return []morrow.Value{"main"}, 10, nil // the reply and the extra fuel to charge
    },
}
```

## What is missing

Replay, stepped runs, strict configuration, debugging, schemas and `Reaches` are only in the [cgo package](../README.md).

## Limits

- **Memory.** Morrow caps every run at 64 MiB, whatever limit you pass. Each engine has 1 GiB for all the scripts it runs, and there is one engine per CPU at most. The largest single run we measured used 297 MiB of it. If several large runs share an engine and use it up, they all end with `ErrEngine`, and later calls get a new engine. An idle engine that holds more than 64 MiB of freed memory is replaced, which returns the memory to the system.
- **Garbage collection.** Go can't interrupt Morrow's code, so garbage collection waits for it. A running script pauses after every 100,000 units of fuel, about 0.1 ms. Compiling doesn't pause.
- **Stack.** Morrow has its own 8 MiB stack. Running out of it stops the process. The compiler's nesting limits prevent this in every test we have.
- **Signed Mac apps.** Notarized apps use Apple's hardened runtime. They need the entitlement `com.apple.security.cs.allow-jit`, or `Compile` returns an error. We tested this on macOS 27.0 on an M4 with local signatures, not with a notarized app. To check your Mac, run `./hardened.sh`.
- **Locked-down systems.** Some systems forbid mapping new executable memory. Morrow can't start there, and `Compile` returns an error.

## How it works

`build.sh` compiles Morrow's compiler, VM and standard library into one file of machine code per CPU. The code makes no operating system calls, so Linux and macOS share it. The Go package embeds that file. On first use it maps the file into memory and makes the code read-only and executable. A small assembly function then switches to a private stack and calls it.

If Morrow's code fails internally, it returns to Go, and the package discards that engine and its memory.

On arm64 the code must not use two registers. macOS reserves `x18`. Go keeps its goroutine pointer in `x28` and reads it in signal handlers. `build.sh` disassembles the file and fails if either appears. Reserving `x28` relies on a compiler flag that rustc 1.100 warns may become an error.

The release workflow builds these files and adds them to the module's Git tag, so they aren't on `main`. To check that a file came from that workflow, run `gh attestation verify image_amd64.elf --repo morrow-lang/morrow`.

## Work on it

You need Go 1.24 or newer, `llvm-objdump` and the pinned Rust toolchain with `rust-src`.

```sh
mise run test-go-embedded
```

This builds the files and runs the conformance cases and stress tests.
