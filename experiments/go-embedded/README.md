# Morrow in Go without cgo

This experiment runs the Rust compiler, VM and standard library inside a Go program. Go users need no C compiler, Rust toolchain or separate library.

## How it works

* `build.sh` compiles the `no_std` crates into one self-contained image per CPU. The image makes no operating system calls, so Linux and macOS share it.
* The Go package embeds the image. On first use it maps the image, applies base relocations and makes the code read-only and executable.
* `enter_*.s` switches to a private 8 MiB stack and calls the image. A guard page stops the process if that stack runs out.
* Host functions run in ordinary Go code. The VM pauses and returns to Go for each call.

On arm64 the image must not use two registers. macOS and Windows own `x18`. Go keeps its goroutine pointer in `x28` and reads it in signal handlers. `build.sh` disassembles the image and fails if either appears.

## Try it

You need the pinned Rust toolchain with `rust-src`, Go 1.24 or newer and `llvm-objdump`.

```sh
./build.sh
CGO_ENABLED=0 go test -v .
```

## Known limits

* One lock covers all programs, so runs don't execute in parallel.
* Go can't pause a call into the image for garbage collection. `Limits.Slice` bounds each call to 100,000 fuel by default.
* A Rust panic or an exhausted 256 MiB arena stops the process.
* Reserving `x28` relies on a compiler flag that rustc 1.100 warns may become an error.
* The hardened runtime is untested. GitHub's Mac runners don't enforce it. Run `./hardened.sh` on a Mac with System Integrity Protection on.
* Replay, strict configuration, debugging and structured diagnostics aren't exposed yet.
