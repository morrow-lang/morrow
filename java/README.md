# Morrow for Java and Kotlin

The `org.morrowlang` package embeds the Morrow language in JVM applications. It talks to `libmorrow_ffi`, the Morrow C library, through the Foreign Function and Memory API that ships with Java 22 and newer. There is no JNI code, no generated glue, and no Maven or Gradle dependency: the binding is plain JDK source.

## Requirements

- Java 22 or newer, 64-bit. The tests run on Temurin 25.
- `libmorrow_ffi` built from this repository (`libmorrow_ffi.so` on Linux, `libmorrow_ffi.dylib` on macOS, `morrow_ffi.dll` on Windows).
- The JVM flag `--enable-native-access=ALL-UNNAMED`. The binding loads a native library and creates downcall handles, which Java treats as restricted operations. Without the flag, current JDKs print a warning, and future JDKs will refuse. If you put the binding in a named module, pass that module's name instead of `ALL-UNNAMED`.

## Run the tests

Build the Rust library, compile the sources and the smoke test, then run the test from the repository root:

```sh
cargo build -p morrow-ffi
javac --release 22 -Xlint:all -Werror -d /tmp/morrow-java-build \
    java/src/org/morrowlang/*.java java/tests/SmokeTest.java
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" \
    java --enable-native-access=ALL-UNNAMED -cp /tmp/morrow-java-build SmokeTest
```

With mise, prefix the `javac` and `java` commands with `mise x java@temurin-25 --`. The test runner has no dependencies. It prints one line per test and exits with status 1 when a test fails.

## Finding the library

The binding loads the library on first use and looks in this order:

1. the path passed to `Morrow.loadLibrary(path)` before any other Morrow call,
2. the `morrow.lib` system property (`-Dmorrow.lib=/path/to/libmorrow_ffi.so`),
3. the `MORROW_LIB` environment variable,
4. the platform file name on the system loader path (`System.mapLibraryName("morrow_ffi")`),
5. `target/debug` and then `target/release` in the working directory or any parent directory.

The first Morrow call throws `MorrowException` with the list of places it tried when no library is found, or when the library reports a C ABI version other than 1. A 32-bit JVM gets `UnsupportedOperationException`.

## Java example

```java
import java.util.List;
import org.morrowlang.*;

String host = "pub extern fn lookup(key: String) -> Int\n";
String main = "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n";

try (SourceSet sources = new SourceSet().add("host", host).add("main", main);
        Program program = sources.compile("main");   // throws CompileException
        Linker linker = new Linker()) {
    linker.bind("host.lookup", args -> {
        String key = ((MorrowValue.StringVal) args.get(0)).value();
        if (key.isEmpty()) {
            throw new HostCallException("lookup needs a key");
        }
        return MorrowValue.of(41L);
    });
    try (Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
        Outcome out = instance.call(vm, "f", List.of(), Limits.DEFAULT.withFuel(10_000));
        System.out.println(out.value() + " " + out.stats().fuelUsed());  // IntVal[value=42] ...
    }
}
```

`instance.call("f")` runs on a fresh `Vm`. Pass your own `Vm` to reuse one VM for many calls.

Every handle (`SourceSet`, `Program`, `Linker`, `Instance`, `Vm`) implements `AutoCloseable`. `close()` is safe to call twice. A handle you forget to close is freed by a `java.lang.ref.Cleaner` once it becomes unreachable, but closing it yourself frees the memory right away.

## Kotlin example

`MorrowValue` is a sealed interface, so Kotlin's `when` over it is exhaustive without an `else` branch:

```kotlin
import org.morrowlang.*

fun describe(v: MorrowValue): String = when (v) {
    is MorrowValue.UnitVal -> "()"
    is MorrowValue.BoolVal -> v.value.toString()
    is MorrowValue.IntVal -> v.value.toString()
    is MorrowValue.FloatVal -> v.value.toString()
    is MorrowValue.StringVal -> v.value
    is MorrowValue.ListVal -> v.items.joinToString(prefix = "[", postfix = "]") { describe(it) }
    is MorrowValue.MapVal -> "${v.entries.size} entries"
    is MorrowValue.OptionVal -> v.value.map { "Some(${describe(it)})" }.orElse("None")
    is MorrowValue.ResultVal -> if (v.isOk) "Ok(${describe(v.value)})" else "Err(${describe(v.value)})"
    is MorrowValue.RecordVal -> v.typeName
    is MorrowValue.VariantVal -> "${v.typeName}::${v.variantName}"
}

fun main() {
    SourceSet().add("main", "pub fn twice(n: Int) -> Int {\n    n * 2\n}\n").use { sources ->
        sources.compile("main").use { program ->
            Linker().use { linker ->
                linker.instantiate(program).use { instance ->
                    println(describe(instance.call("twice", MorrowValue.of(21L)).value()))  // 42
                }
            }
        }
    }
}
```

Compile Kotlin against the binding's classes and run with the same `--enable-native-access=ALL-UNNAMED` flag.

## Values

| Morrow | Java |
| --- | --- |
| `Unit` | `MorrowValue.UNIT` (a `UnitVal`) |
| `Bool` | `BoolVal(boolean)` |
| `Int` | `IntVal(long)`, from `Long.MIN_VALUE` to `Long.MAX_VALUE` |
| `Float` | `FloatVal(double)`; NaN and infinities throw `IllegalArgumentException` |
| `String` | `StringVal(String)`; unpaired surrogates throw `IllegalArgumentException` |
| `List<T>` | `ListVal(List<MorrowValue>)` |
| `Map<K, V>` | `MapVal(Map<MapKey, MorrowValue>)` with all `IntKey` or all `StringKey` keys |
| `Option<T>` | `OptionVal(Optional<MorrowValue>)` |
| `Result<T, E>` | `ResultVal(boolean isOk, MorrowValue value)` |
| record | `RecordVal(String typeName, List<MorrowValue> fields)` |
| enum variant | `VariantVal(String typeName, String variantName, List<MorrowValue> payload)` |

The factories `MorrowValue.of(...)`, `list`, `map`, `some`, `none`, `ok`, `err`, `record`, and `variant` build values. A type name is `Point` for a type in the root module and `module.Point` otherwise. Record fields are in declaration order. Maps read back from Morrow iterate in key order.

`UNIT` and `MorrowValue.none()` are different values, so a `Unit` never turns into `Option::None` by accident. Every value is an immutable record with structural `equals`.

## Host functions

The binding never lets native code call into the JVM. `Linker.bind` and `Linker.bindAsync` declare each extern with `morrow_linker_defer`. When a script calls the extern, the VM suspends and returns the call to Java. The binding then runs your function on the Java side and hands the reply back to the VM. Two things follow from this design:

- A Java exception inside a host function can never unwind through native frames, so it cannot crash the JVM.
- Host functions run outside any native frame. Blocking I/O on a virtual thread unmounts it normally and never pins its carrier thread. Only the VM's own instruction slices run natively, and the slice fuel bounds them.

A `HostFunction` returns a `MorrowValue` (returning `null` replies `UNIT`). An `AsyncHostFunction` returns a `CompletableFuture<MorrowValue>`.

- Throw `HostCallException(message)`, or complete the future with it, to fail the call. The run traps with `TrapKind.HOST_ERROR` and the call throws `TrapException`.
- Any other exception cancels the run and propagates. A checked exception arrives wrapped in a `MorrowException`.
- A reply of the wrong type traps with `TrapKind.HOST_TYPE_MISMATCH`.
- A deferred extern without a Java function fails with a `HostError` trap that says `no host function bound for <name>`.

## Running calls

`instance.call(vm, export, args, limits)` drives the run to completion on the calling thread and joins any async host functions. It works on platform threads and virtual threads alike.

`instance.callAsync(vm, export, args, limits, sliceFuel, executor)` returns a `CompletableFuture<Outcome>`. It runs each slice of at most `sliceFuel` fuel on the executor and resubmits the run after every slice. It waits for async host functions without holding a thread. `future.cancel(true)` cancels the pending host future, waits for the current slice to end, and leaves the VM idle and reusable. `instance.callAsync(export, args)` does the same on a fresh VM driven by virtual threads.

The result and the stats (`fuelUsed`, `memPeak`) are identical for every slice size.

## Stepped API

For full control, drive the VM yourself:

```java
vm.start(instance, "sum", MorrowValue.of("a"), MorrowValue.of("b"));
StepResult step;
while (!((step = vm.resume(1_000)) instanceof StepResult.Done)) {
    if (step instanceof StepResult.HostCall call) {
        vm.provide(MorrowValue.of(10L));   // or vm.provideError("message")
    }
}
```

`resume(sliceFuel)` returns `Yielded`, `HostCall`, or `Done`. `provide` and `provideError` return `false` when the reply made the run trap; the next `resume` throws the `TrapException`. `cancel()` abandons the run and may be called from any thread.

## Errors

- `MorrowException` is the unchecked base class. `status()` returns the C status code as a `Status`.
- `CompileException` carries `diagnosticsJson()`, the compiler's diagnostics document.
- `TrapException` carries `kind()`, `message()`, `json()`, `fuelUsed()`, and `memPeak()`. The VM is idle again after a trap.

## Inspecting programs

- `program.schemaJson()` returns the capability manifest: every export with the externs it may call, every extern, every user type, and the SHA-256 of the bytecode image.
- `program.exportReachesJson("sum")` returns the sorted externs one export can reach, for example `["host.log","host.lookup"]`.
- `program.encode()` returns the `.mrb` bytecode image, and `Program.load(bytes)` validates and loads one.

## Threads

A `Program` and an `Instance` can be shared between threads. Give each thread or concurrent run its own `Vm`. A `Vm` serializes its own native calls with a lock, so `cancel()` is safe from any thread, but it runs only one call at a time.
