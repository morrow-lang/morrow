# Morrow for C#

Embed Morrow scripts in .NET 8+, Godot C#, or Unity with a managed assembly and
the Morrow native library. The binding uses only .NET framework APIs. Host
handlers run in managed code when the VM pauses for a reply.

## Build and load

From the repository root, build the native library and both managed targets.

```sh
cargo build --release -p morrow-ffi
dotnet build csharp/Morrow/Morrow.csproj -c Release
```

- **.NET 8+** Add a project reference to `csharp/Morrow/Morrow.csproj`. Place
  the native library beside your application or set `MORROW_LIB` to its
  absolute path before the first Morrow call.
- **Godot C#** Use the .NET editor. Add the same project reference to your
  game's `.csproj`. Bundle the native library beside the managed assemblies
  in each desktop export. During development, set `MORROW_LIB` before
  starting the editor. [Godot C# setup](https://docs.godotengine.org/en/stable/tutorials/scripting/c_sharp/index.html)
- **Unity** Copy `csharp/Morrow/bin/Release/netstandard2.1/Morrow.dll`
  into `Assets/Plugins`. Import the native library as a desktop plug-in and
  select the matching platform and CPU in the Plugin Inspector. Package the
  macOS plug-in in a bundle named `morrow_ffi.bundle`.
  [Unity desktop plug-ins](https://docs.unity3d.com/6000.0/Documentation/Manual/PluginsForDesktop.html)

Cargo builds `libmorrow_ffi.so` on Linux, `libmorrow_ffi.dylib` on macOS, and
`morrow_ffi.dll` on Windows. Use a library that matches the host's platform
and architecture. The `netstandard2.1` build uses the host's plug-in loader.

## Compile and call

```csharp
using Morrow;

using var sources = new SourceSet();
sources.Add("host", "pub extern fn double_value(n: Int) -> Int\n");
sources.Add("main", "import host\npub fn run(n: Int) -> Int { host.double_value(n) }\n");
using var program = sources.Compile("main");

using var linker = new Linker();
linker.Bind("host.double_value", args => args[0].AsInt() * 2);
using var instance = linker.Instantiate(program);
using var vm = new Vm();

var result = instance.Call(vm, "run", new MorrowValue[] { 21 });
System.Console.WriteLine(result.Value.AsInt()); // 42
```

Use `Program.Encode()` and `Morrow.Program.Load(bytes)` to ship precompiled
`.mrb` files. Inspect the interface with `SchemaJson()` or list the externs
an export can reach with `ExportReachesJson("run")`.

`MorrowValue` copies lists, maps, and fields when you construct them. Use
`Some`, `None`, `Ok`, and `Err` for option and result values. Pass record and
variant fields in declaration order. Use the type names returned by
`SchemaJson()` for records and enums.

## Async calls and frame loops

Use `BindAsync` for handlers that return a task, then use `CallAsync` to
invoke them. Call it from the engine's main thread to keep continuations on
the engine's synchronization context. Pass a cancellation token to end a
run while it is between slices or awaiting a reply. Handlers receive that
token so they can stop their own work.

For a fixed budget per Unity `Update()` or Godot `_Process()`, use `Defer` when
linking an extern you want to handle manually. Call `Start` once, then call
`Resume(vm, sliceFuel)` on each frame. `Yielded` means you can resume on the
next frame. For `HostCall`, read the name and arguments from
`step.HostCall`, then use `Provide` before resuming. `Done` carries the
return value and resource counters in `step.Outcome`. Use `Cancel` to abandon
an active raw run. Use a separate VM for each concurrent run.

`MorrowCompileException` carries `DiagnosticsJson`. `MorrowTrapException`
carries the trap kind, message, fuel used, and peak memory. Throw
`MorrowHostException` from a managed handler or use `ProvideError` in a raw
run to report a host failure as a trap. Other handler exceptions propagate
to the caller after the VM cancels the run.

## Record and replay

Call `vm.SetRecording(true)` before starting a run. After return or a trap,
call `vm.TakeTranscriptJson()` to retrieve the latest recording once. Call
`program.ReplayJson(transcript)` to verify the result and resource counters
using the recorded replies. The transcript contains the guest arguments and
host replies, so store it wherever that data belongs.

## Run the smoke tests

The console test runner uses the .NET 9 SDK. For example, on Linux:

```sh
cargo build -p morrow-ffi
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" \
  mise x dotnet@9 -- dotnet run --project csharp/Morrow.Tests/Morrow.Tests.csproj
```
