# Morrow for Python

The `morrow` package embeds the Morrow language in Python. It uses only `ctypes` from the standard library and loads `libmorrow_ffi`, the Morrow C library. It needs Python 3.10 or newer and has no runtime dependencies.

## Install

In a virtual environment, install `morrow` from [PyPI](https://pypi.org/project/morrow/):

```sh
python -m pip install morrow
```

The published wheels bundle the native library for Linux (x86-64 and ARM64, glibc 2.28 or newer from the next release; 1.5.0 wheels require glibc 2.39), macOS (Apple silicon and Intel) and Windows (x86-64). You can also install wheels directly from [GitHub Releases](https://github.com/morrow-lang/morrow/releases/latest).

On other platforms, run `python -m pip install ./python` and `cargo build --release -p morrow-ffi` from the repository root. Set `MORROW_LIB` to the path of the library you built.

## Run the tests

Build the Rust library first, then run the tests from the repository root:

```sh
cargo build -p morrow-ffi
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" PYTHONPATH=python/src \
    python3 -m unittest discover -s python/tests -v
```

On macOS the library is `libmorrow_ffi.dylib`; on Windows it is `morrow_ffi.dll`.

## Build a platform wheel

`python/scripts/build_wheel.py` packs the package and one built library into a wheel. It needs only the Python 3.11+ standard library.

```sh
cargo build --release -p morrow-ffi
python3 python/scripts/build_wheel.py --lib target/release/libmorrow_ffi.so \
    --plat manylinux_2_28_x86_64 --out-dir dist
```

## Finding the library

The package looks for the library in this order:

1. the library bundled in `morrow/_native/` by a platform wheel,
2. the path in the `MORROW_LIB` environment variable,
3. a library file next to the package,
4. `ctypes.util.find_library("morrow_ffi")`,
5. the platform's default file name on the system loader path.

Import fails with `ImportError` when the library reports an ABI version other than 1.

## Example

```python
import morrow

with morrow.SourceSet() as sources:
    sources.add("host", "pub extern fn lookup(key: String) -> Int\n")
    sources.add("main", 'import host\npub fn f() -> Int {\n    host.lookup("a") + 1\n}\n')
    program = sources.compile("main")  # raises morrow.CompileError

linker = morrow.Linker()

@linker.bind("host.lookup")
def lookup(key: str) -> int:
    if not key:
        raise morrow.HostCallError("lookup needs a key")
    return 41

instance = linker.instantiate(program)
result = instance.call("f", limits=morrow.Limits(fuel=10_000))
print(result.value, result.stats.fuel_used)  # 42 ...
```

`instance.call` runs on a fresh `Vm`. Create a `morrow.Vm()` and use `vm.call(instance, ...)` to reuse one VM for many calls.

All handles close themselves when garbage collected. Use `with` or `close()` to free them right away.

## Values

| Morrow | Python |
| --- | --- |
| `Unit` | `None` |
| `Bool` | `bool` |
| `Int` | `int` (signed 64-bit; larger values raise `OverflowError`) |
| `Float` | `float` (NaN and infinities raise `ValueError`) |
| `String` | `str` |
| `List<T>` | `list` (a `tuple` is accepted as input) |
| `Map<K, V>` | `dict` with all `int` or all `str` keys |
| record | `morrow.Record(type_name, fields)` |
| enum variant | `morrow.Variant(type_name, variant_name, fields)` |

`None` always means `Unit`. Write `Option::None` as `morrow.Option.none()` and `Some(x)` as `morrow.Option.some(x)`, so the two never mix. `morrow.MorrowResult.ok(x)` and `.err(e)` build `Result` values. `bool` is checked before `int`, so `True` never becomes `1`.

## Host functions and errors

A host function receives the call's arguments as Python values and returns the reply.

- Raise `morrow.HostCallError(message)` to fail the call. The run then traps with `TrapKind.HOST_ERROR`, and `call` raises `morrow.TrapError`.
- Any other exception cancels the run and propagates unchanged.
- A reply of the wrong type traps with `TrapKind.HOST_TYPE_MISMATCH`.

`TrapError` has `kind`, `message`, `json`, and `stats`. Other failures raise `morrow.MorrowError` with a `status`.

## Async host functions

`vm.call_async` and `instance.call_async` await `async def` host functions. With a `slice_fuel`, they also give the event loop a turn after each slice. Cancelling the task cancels the run.

```python
@linker.bind("host.lookup")
async def lookup(key: str) -> int:
    await asyncio.sleep(0.1)
    return 41

result = await instance.call_async("f", slice_fuel=1_000)
```

The synchronous `call` raises `TypeError` when it reaches an `async def` host function.

## How host calls work

`Linker.bind` keeps the Python function and declares the extern with `morrow_linker_defer`. `Vm.call` runs the export with the stepped ABI (`start`, then `resume` in a loop). When the program calls a deferred extern, the binding copies the name and arguments into Python, runs the function, and answers with `provide` or `provide_error`. No C callback ever calls into Python.

## Stepped runs

The raw stepped API lets you answer host calls yourself:

```python
vm = morrow.Vm()
vm.start(instance, "f")
while True:
    step = vm.resume(1_000)  # raises TrapError when the run traps
    if isinstance(step, morrow.StepDone):
        print(step.value, step.stats)
        break
    if isinstance(step, morrow.StepHostCall):
        vm.provide(41)  # or vm.provide_error("...")
    # StepYielded: do other work, then resume again
```

`vm.cancel()` abandons the active run. `provide` returns `False` when the reply ended the run; the next `resume` raises the trap.

## Schema and reachability

`program.schema()` returns the capability manifest as a dict: every export with the externs it may call, every extern, every user type, and the SHA-256 of the bytecode. `program.export_reaches("f")` returns the sorted externs one export can reach. `schema_json()` and `export_reaches_json()` return the raw JSON text.

## Strict configuration

`morrow.ConfigProgram` composes ordered JSON layers into the typed arguments of a pure export, then runs it under your limits. It needs a library built with `cargo build -p morrow-ffi --features config`. `morrow.config_supported()` tells you whether the loaded library has it.

```python
config = morrow.ConfigProgram.compile({"app": source}, "app")
result = config.evaluate("main", [("base.json", {"web": {"port": 443}})], deny_conflicts=True)
print(result.json(), result.stats.fuel_used)
```

Rejected input raises `morrow.ConfigError` with `kind`, `path` and `layer`. The tests in `tests/test_config.py` skip when the feature is missing. See [Strict configuration from C, Python, Go and Zig](../docs/configuration-bindings.md).
