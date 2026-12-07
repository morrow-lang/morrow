using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using Morrow;
using Value = Morrow.MorrowValue;

internal static class Smoke
{
    private const string Host = """
        pub extern fn lookup(key: String) -> Int
        pub extern fn log(message: String) -> Unit
        pub extern fn fail(message: String) -> Int
        """;

    private const string Plugin = """
        import host

        pub fn sum(a: String, b: String) -> Int {
            host.log(a)
            host.lookup(a) + host.lookup(b)
        }
        pub fn explode(message: String) -> Int { host.fail(message) }
        pub fn spin(n: Int) -> Int {
            let mut i = 0
            while i < n {
                i += 1
            }
            i
        }
        pub fn grow(n: Int) -> List<Int> {
            let mut xs: List<Int> = []
            for i in 0..n {
                xs.push(i)
            }
            xs
        }
        pub fn divide(x: Int) -> Int { 42 / x }
        """;

    private const string Values = """
        pub record Point { x: Int, y: Float, }
        pub enum Shape { Circle(Float), Dot, }
        pub record All {
            unit: Unit,
            flag: Bool,
            min: Int,
            max: Int,
            ratio: Float,
            name: String,
            tags: List<String>,
            ids: Map<Int, String>,
            names: Map<String, Int>,
            origin: Point,
            shape: Shape,
            dot: Shape,
            maybe: Option<Int>,
            nothing: Option<Unit>,
            ok: Result<Int, String>,
            err: Result<Int, String>,
        }
        pub fn echo(a: All) -> All { a }
        pub fn echo_unit(u: Unit) -> Unit { u }
        pub fn echo_option(o: Option<Unit>) -> Option<Unit> { o }
        pub fn echo_bool(b: Bool) -> Bool { b }
        """;

    private static readonly Value[] SumArgs = ["a", "b"];

    public static async Task<int> Main()
    {
        (string Name, Func<Task> Run)[] tests =
        [
            Test(nameof(AbiVersion), AbiVersion),
            Test(nameof(Diagnostics), Diagnostics),
            Test(nameof(BytecodeRoundTrip), BytecodeRoundTrip),
            Test(nameof(SchemaAndReachability), SchemaAndReachability),
            Test(nameof(DisposedHandles), DisposedHandles),
            Test(nameof(ValuesRoundTrip), ValuesRoundTrip),
            Test(nameof(UnitAndOption), UnitAndOption),
            Test(nameof(BoolAndIntAreDistinct), BoolAndIntAreDistinct),
            Test(nameof(ValueImmutabilityAndEquality), ValueImmutabilityAndEquality),
            Test(nameof(RejectedValues), RejectedValues),
            Test(nameof(LinkErrors), LinkErrors),
            Test(nameof(SyncHostCalls), SyncHostCalls),
            Test(nameof(HostExceptionBecomesTrap), HostExceptionBecomesTrap),
            Test(nameof(UnexpectedHostExceptionCancels), UnexpectedHostExceptionCancels),
            Test(nameof(AsyncHandlerRequiresCallAsync), AsyncHandlerRequiresCallAsync),
            (nameof(AsyncHostCalls), AsyncHostCalls),
            (nameof(CancelAsyncHostCall), CancelAsyncHostCall),
            (nameof(CancelWhileHostKeepsWorking), CancelWhileHostKeepsWorking),
            Test(nameof(CancelBetweenSlicesOnCapturedContext), CancelBetweenSlicesOnCapturedContext),
            Test(nameof(RawSteppingAndSliceParity), RawSteppingAndSliceParity),
            Test(nameof(RawProvideErrors), RawProvideErrors),
            Test(nameof(RawCancelAndReuse), RawCancelAndReuse),
            Test(nameof(ResourceTraps), ResourceTraps),
            Test(nameof(RecordAndReplay), RecordAndReplay),
            Test(nameof(RecordTrapAndCancel), RecordTrapAndCancel),
        ];

        int passed = 0;
        foreach (var test in tests)
        {
            try
            {
                await test.Run();
                Console.WriteLine($"PASS {test.Name}");
                passed++;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine($"FAIL {test.Name}: {error}");
            }
        }
        Console.WriteLine($"{passed}/{tests.Length} C# smoke tests passed.");
        return passed == tests.Length ? 0 : 1;
    }

    private static (string, Func<Task>) Test(string name, Action run) =>
        (name, () => { run(); return Task.CompletedTask; });

    private static void Equal<T>(T expected, T actual)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
            throw new InvalidOperationException($"Expected {expected}, got {actual}.");
    }

    private static void Check(bool condition, string message)
    {
        if (!condition)
            throw new InvalidOperationException(message);
    }

    private static T Throws<T>(Action action) where T : Exception
    {
        try { action(); }
        catch (T error) { return error; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }

    private static async Task ThrowsAsync<T>(Func<Task> action) where T : Exception
    {
        try { await action(); }
        catch (T) { return; }
        throw new InvalidOperationException($"Expected {typeof(T).Name}.");
    }

    private static Program CompilePlugin()
    {
        using var sources = new SourceSet();
        sources.Add("host", Host);
        sources.Add("plugin", Plugin);
        return sources.Compile("plugin");
    }

    private static Program CompileValues()
    {
        using var sources = new SourceSet();
        sources.Add("values", Values);
        return sources.Compile("values");
    }

    private static Linker DeferredLinker()
    {
        var linker = new Linker();
        linker.Defer("host.log");
        linker.Defer("host.lookup");
        linker.Defer("host.fail");
        return linker;
    }

    private static long Lookup(IReadOnlyList<Value> args) => args[0].AsString() == "a" ? 10 : 32;

    private static Linker SyncLinker(List<string>? seen = null)
    {
        var linker = new Linker();
        linker.Bind("host.log", args =>
        {
            seen?.Add($"log:{args[0].AsString()}");
            return Value.Unit;
        });
        linker.Bind("host.lookup", args =>
        {
            seen?.Add($"lookup:{args[0].AsString()}");
            return Lookup(args);
        });
        linker.Bind("host.fail", args => throw new MorrowHostException(args[0].AsString()));
        return linker;
    }

    private static void AbiVersion() => Equal(1u, MorrowRuntime.AbiVersion);

    private static void Diagnostics()
    {
        using var sources = new SourceSet();
        sources.Add("bad", """pub fn broken() -> Int { "bad" }""");
        var exception = Throws<MorrowCompileException>(() => sources.Compile("bad"));
        Equal(MorrowStatus.Compile, exception.Status);
        using var json = JsonDocument.Parse(exception.DiagnosticsJson);
        Equal(false, json.RootElement.GetProperty("ok").GetBoolean());
        Check(json.RootElement.GetProperty("diagnostics").GetArrayLength() > 0, "Compilation produced no diagnostics.");
        Check(exception.DiagnosticsJson.Contains("bad"), "The diagnostics omitted the source.");
    }

    private static void BytecodeRoundTrip()
    {
        using var original = CompilePlugin();
        var bytecode = original.Encode();
        Check(bytecode.AsSpan(0, 4).SequenceEqual("MRBC"u8), "Unexpected bytecode header.");
        using var loaded = Program.Load(bytecode);
        Check(bytecode.SequenceEqual(loaded.Encode()), "Encoded bytecode changed after load.");
        using var linker = DeferredLinker();
        using var instance = linker.Instantiate(loaded);
        using var vm = new Vm();
        Equal(8L, instance.Call(vm, "spin", [8]).Value.AsInt());
        bytecode[0] = 0;
        Equal(MorrowStatus.BadBytecode, Throws<MorrowException>(() => Program.Load(bytecode)).Status);
    }

    private static void SchemaAndReachability()
    {
        using var program = CompilePlugin();
        Equal("[\"host.log\",\"host.lookup\"]", program.ExportReachesJson("sum"));
        Equal("[]", program.ExportReachesJson("spin"));
        Equal(MorrowStatus.NotFound, Throws<MorrowException>(() => program.ExportReachesJson("missing")).Status);
        using var schema = JsonDocument.Parse(program.SchemaJson());
        Equal(1, schema.RootElement.GetProperty("schema_version").GetInt32());
        Equal(64, schema.RootElement.GetProperty("program_sha256").GetString()!.Length);
        Check(schema.RootElement.GetProperty("exports").EnumerateArray().Any(
            entry => entry.GetProperty("name").GetString() == "sum"), "The schema omitted sum.");
    }

    private static void DisposedHandles()
    {
        using var sources = new SourceSet();
        sources.Dispose();
        Throws<ObjectDisposedException>(() => sources.Add("x", ""));
        using var program = CompilePlugin();
        using var linker = SyncLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        program.Dispose();
        linker.Dispose();
        Throws<ObjectDisposedException>(() => program.Encode());
        Throws<ObjectDisposedException>(() => linker.Defer("host.other"));
        Equal(42L, instance.Call(vm, "sum", SumArgs).Value.AsInt());
        instance.Start(vm, "spin", [9]);
        instance.Dispose();
        Equal(9L, instance.Resume(vm).Outcome.Value.AsInt());
        Throws<ObjectDisposedException>(() => instance.Call(vm, "spin", [1]));
        vm.Dispose();
        Throws<ObjectDisposedException>(() => vm.SetRecording(true));
    }

    private static void ValuesRoundTrip()
    {
        using var program = CompileValues();
        using var linker = new Linker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        const string text = "héllo\0 🌍 日本語\t";
        var value = Value.Record("All",
            Value.Unit, true, long.MinValue, long.MaxValue, double.Epsilon, text,
            Value.List([text, "second"]),
            Value.Map(new Dictionary<MorrowMapKey, Value> { [long.MinValue] = "min", [long.MaxValue] = "max" }),
            Value.Map(new Dictionary<MorrowMapKey, Value> { ["🌍"] = 2L, ["é"] = 1L }),
            Value.Record("Point", 12L, 3.5),
            Value.Variant("Shape", "Circle", 9.5), Value.Variant("Shape", "Dot"),
            Value.Some(123L), Value.None, Value.Ok(456L), Value.Err("nope"));

        var result = instance.Call(vm, "echo", [value]).Value;
        Equal(value, result);
        Equal(value.GetHashCode(), result.GetHashCode());
        Equal(long.MinValue, result.Fields[2].AsInt());
        Equal(long.MaxValue, result.Fields[3].AsInt());
        Equal(text, result.Fields[5].AsString());
    }

    private static void UnitAndOption()
    {
        using var program = CompileValues();
        using var linker = new Linker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();

        Equal(Value.Unit, instance.Call(vm, "echo_unit", [default]).Value);
        Equal(Value.None, instance.Call(vm, "echo_option", [Value.None]).Value);
        Equal(Value.Some(Value.Unit), instance.Call(vm, "echo_option", [Value.Some(default)]).Value);
        Check(Value.None != Value.Unit, "None and Unit must be distinct.");
    }

    private static void BoolAndIntAreDistinct()
    {
        using var program = CompileValues();
        using var linker = new Linker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        Equal(false, instance.Call(vm, "echo_bool", [false]).Value.AsBool());
        Throws<MorrowTrapException>(() => instance.Call(vm, "echo_bool", [1L]));
        Throws<InvalidOperationException>(() => Value.Bool(true).AsInt());
    }

    private static void ValueImmutabilityAndEquality()
    {
        Value[] fields = [1L];
        var record = Value.Record("values.Point", fields);
        var variant = Value.Variant("values.Shape", "Circle", fields);
        var list = Value.List(fields);
        fields[0] = 2L;
        Equal(1L, record.Fields[0].AsInt());
        Equal(1L, variant.Fields[0].AsInt());
        Equal(1L, list.AsList()[0].AsInt());
        var entries = new Dictionary<MorrowMapKey, Value> { ["b"] = 2L, ["a"] = 1L };
        var map = Value.Map(entries);
        entries.Clear();
        var reordered = Value.Map(new Dictionary<MorrowMapKey, Value> { ["a"] = 1L, ["b"] = 2L });
        Equal(map, reordered);
        Equal(map.GetHashCode(), reordered.GetHashCode());
        Equal("Some(1)", Value.Some(1L).ToString());
        Equal("\"a\\nb\"", Value.String("a\nb").ToString());
        Equal(Value.Float(0), Value.Float(-0.0));
    }

    private static void RejectedValues()
    {
        Throws<ArgumentOutOfRangeException>(() => Value.Float(double.NaN));
        Throws<ArgumentOutOfRangeException>(() => Value.Float(double.PositiveInfinity));
        Throws<ArgumentException>(() => Value.Map(new Dictionary<MorrowMapKey, Value> { [1L] = 2L, ["b"] = 3L }));
        using var program = CompileValues();
        using var linker = new Linker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        Throws<EncoderFallbackException>(() => instance.Call(vm, "echo_unit", [Value.List([1L, "\ud800"])]));
        Equal(MorrowStatus.InvalidArgument, Throws<MorrowException>(() =>
            instance.Call(vm, "echo_unit", [Value.Record("", 1L)])).Status);
        Equal(Value.Unit, instance.Call(vm, "echo_unit", [default]).Value);
    }

    private static void LinkErrors()
    {
        using var program = CompilePlugin();
        using var empty = new Linker();
        Equal(MorrowStatus.Link, Throws<MorrowException>(() => empty.Instantiate(program)).Status);
        using var linker = SyncLinker();
        Equal(MorrowStatus.Link, Throws<MorrowException>(() => linker.Defer("host.log")).Status);
        Equal(MorrowStatus.InvalidArgument, Throws<MorrowException>(() => linker.Defer("")).Status);
        Equal(MorrowStatus.InvalidArgument, Throws<MorrowException>(() => linker.Defer("")).Status);
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        Equal(MorrowStatus.NotFound, Throws<MorrowException>(() => instance.Call(vm, "unknown")).Status);
    }

    private static void SyncHostCalls()
    {
        var seen = new List<string>();
        using var program = CompilePlugin();
        using var linker = SyncLinker(seen);
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        var outcome = instance.Call(vm, "sum", SumArgs, sliceFuel: 1);
        Equal(42L, outcome.Value.AsInt());
        Equal("log:a,lookup:a,lookup:b", string.Join(",", seen));
        Check(outcome.Stats.FuelUsed > 0 && outcome.Stats.MemPeak > 0, "Expected measured resource usage.");
    }

    private static void HostExceptionBecomesTrap()
    {
        using var program = CompilePlugin();
        using var linker = SyncLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        var error = Throws<MorrowTrapException>(() => instance.Call(vm, "explode", ["disk offline"]));
        Equal(MorrowTrapKind.HostError, error.Kind);
        Equal("disk offline", error.Message);
        Check(error.FuelUsed > 0 && error.MemPeak > 0, "Expected resource usage on the trap.");
        Equal(42L, instance.Call(vm, "sum", SumArgs).Value.AsInt());
    }

    private static void UnexpectedHostExceptionCancels()
    {
        using var program = CompilePlugin();
        using var linker = new Linker();
        linker.Bind("host.log", _ => Value.Unit);
        linker.Bind("host.lookup", _ => throw new KeyNotFoundException());
        linker.Defer("host.fail");
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        Throws<KeyNotFoundException>(() => instance.Call(vm, "sum", SumArgs));
        Equal(MorrowStatus.BadState, Throws<MorrowException>(() => instance.Resume(vm)).Status);
        Equal(3L, instance.Call(vm, "spin", [3]).Value.AsInt());
        Equal(MorrowTrapKind.HostError, Throws<MorrowTrapException>(() =>
            instance.Call(vm, "explode", ["x"])).Kind);
    }

    private static void AsyncHandlerRequiresCallAsync()
    {
        using var program = CompilePlugin();
        using var linker = new Linker();
        linker.Bind("host.log", _ => Value.Unit);
        linker.BindAsync("host.lookup", (_, _) => Task.FromResult(Value.Int(1)));
        linker.Defer("host.fail");
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        Throws<InvalidOperationException>(() => instance.Call(vm, "sum", SumArgs));
        Equal(3L, instance.Call(vm, "spin", [3]).Value.AsInt());
    }

    private static async Task AsyncHostCalls()
    {
        var seen = new List<string>();
        using var program = CompilePlugin();
        using var linker = new Linker();
        linker.Bind("host.log", args => { seen.Add($"log:{args[0].AsString()}"); return Value.Unit; });
        linker.BindAsync("host.lookup", async (args, _) =>
        {
            await Task.Yield();
            seen.Add($"lookup:{args[0].AsString()}");
            return Lookup(args);
        });
        linker.BindAsync("host.fail", async (args, _) =>
        {
            await Task.Yield();
            throw new MorrowHostException(args[0].AsString());
        });

        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        using var other = new Vm();
        var outcomes = await Task.WhenAll(instance.CallAsync(vm, "sum", SumArgs),
            instance.CallAsync(other, "spin", [200], sliceFuel: 25));
        Equal(42L, outcomes[0].Value.AsInt());
        Equal(200L, outcomes[1].Value.AsInt());
        Equal(instance.Call(other, "spin", [200]).Stats, outcomes[1].Stats);
        Equal("log:a,lookup:a,lookup:b", string.Join(",", seen));
        await ThrowsAsync<MorrowTrapException>(() => instance.CallAsync(vm, "explode", ["async error"]));
    }

    private static async Task CancelAsyncHostCall()
    {
        using var program = CompilePlugin();
        using var linker = new Linker();
        using var cancellation = new CancellationTokenSource();
        var entered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        linker.Bind("host.log", _ => Value.Unit);
        linker.BindAsync("host.lookup", async (_, ct) =>
        {
            Equal(cancellation.Token, ct);
            entered.SetResult();
            await Task.Delay(Timeout.Infinite, ct);
            return 0L;
        });
        linker.Defer("host.fail");
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        vm.SetRecording(true);
        var run = instance.CallAsync(vm, "sum", SumArgs, ct: cancellation.Token);
        await entered.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Equal(MorrowStatus.Reentrant, Throws<MorrowException>(() => instance.Call(vm, "spin", [1])).Status);
        cancellation.Cancel();
        await ThrowsAsync<OperationCanceledException>(() => run.WaitAsync(TimeSpan.FromSeconds(5)));
        Equal<string?>(null, vm.TakeTranscriptJson());
        Equal(3L, instance.Call(vm, "spin", [3]).Value.AsInt());
    }

    private static async Task CancelWhileHostKeepsWorking()
    {
        using var program = CompilePlugin();
        using var linker = new Linker();
        using var cancellation = new CancellationTokenSource();
        var entered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var reply = new TaskCompletionSource<Value>(TaskCreationOptions.RunContinuationsAsynchronously);
        linker.Defer("host.log");
        linker.Defer("host.lookup");
        linker.BindAsync("host.fail", (_, _) =>
        {
            entered.SetResult();
            return reply.Task;
        });
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        var run = instance.CallAsync(vm, "explode", ["wait"], ct: cancellation.Token);
        await entered.Task.WaitAsync(TimeSpan.FromSeconds(5));
        cancellation.Cancel();
        await ThrowsAsync<OperationCanceledException>(() => run.WaitAsync(TimeSpan.FromSeconds(5)));
        Equal(3L, instance.Call(vm, "spin", [3]).Value.AsInt());
        reply.SetResult(99L);
    }

    // Pump posted continuations on one thread, like a game engine synchronization context.
    private sealed class FrameContext : SynchronizationContext
    {
        internal readonly ConcurrentQueue<Action> Frames = new();
        public override void Post(SendOrPostCallback callback, object? state) =>
            Frames.Enqueue(() => callback(state));
    }

    private static void CancelBetweenSlicesOnCapturedContext()
    {
        using var program = CompilePlugin();
        using var linker = SyncLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        var context = new FrameContext();
        var previous = SynchronizationContext.Current;
        using var cancellation = new CancellationTokenSource();
        SynchronizationContext.SetSynchronizationContext(context);
        try
        {
            var run = instance.CallAsync(vm, "spin", [1_000], sliceFuel: 1, ct: cancellation.Token);
            Check(context.Frames.TryDequeue(out var first), "The first slice did not post to the context.");
            first!();
            Check(context.Frames.TryDequeue(out var second), "The second slice did not post to the context.");
            cancellation.Cancel();
            second!();
            Throws<OperationCanceledException>(() => run.GetAwaiter().GetResult());
            Equal(6L, instance.Call(vm, "spin", [6]).Value.AsInt());
        }
        finally
        {
            SynchronizationContext.SetSynchronizationContext(previous);
        }
    }

    private static void RawSteppingAndSliceParity()
    {
        using var program = CompilePlugin();
        using var linker = DeferredLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        MorrowStats? baseline = null;
        foreach (ulong slice in new ulong[] { ulong.MaxValue, 1, 3, 10 })
        {
            Equal(StepKind.Yielded, instance.Start(vm, "sum", SumArgs).Kind);
            var order = new List<string>();
            StepResult step;
            while ((step = instance.Resume(vm, slice)).Kind != StepKind.Done)
            {
                if (step.Kind == StepKind.Yielded)
                    continue;
                var call = step.HostCall;
                order.Add($"{call.Name}:{call.Arguments[0].AsString()}");
                var reply = call.Name == "host.lookup" ? Value.Int(Lookup(call.Arguments)) : Value.Unit;
                Equal(StepKind.Yielded, instance.Provide(vm, reply, hostFuel: 7).Kind);
            }
            Equal("host.log:a,host.lookup:a,host.lookup:b", string.Join(",", order));
            Equal(42L, step.Outcome.Value.AsInt());
            baseline ??= step.Outcome.Stats;
            Equal(baseline.Value, step.Outcome.Stats);
        }
    }

    private static void RawProvideErrors()
    {
        using var program = CompilePlugin();
        using var linker = DeferredLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        instance.Start(vm, "explode", ["expected"]);
        Equal(StepKind.HostCall, instance.Resume(vm).Kind);
        var hostError = Throws<MorrowTrapException>(() => instance.ProvideError(vm, "deferred failure"));
        Equal(MorrowTrapKind.HostError, hostError.Kind);
        Equal("deferred failure", hostError.Message);
        instance.Start(vm, "explode", ["wrong reply"]);
        Equal(StepKind.HostCall, instance.Resume(vm).Kind);
        Equal(MorrowTrapKind.HostTypeMismatch,
            Throws<MorrowTrapException>(() => instance.Provide(vm, "wrong type")).Kind);
        instance.Start(vm, "explode", ["fuel"]);
        Equal(StepKind.HostCall, instance.Resume(vm).Kind);
        Equal(MorrowTrapKind.OutOfFuel,
            Throws<MorrowTrapException>(() => instance.Provide(vm, 1L, ulong.MaxValue)).Kind);
    }

    private static void RawCancelAndReuse()
    {
        using var program = CompilePlugin();
        using var linker = DeferredLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        instance.Start(vm, "spin", [1000]);
        Equal(StepKind.Yielded, instance.Resume(vm, 1).Kind);
        instance.Cancel(vm);
        Equal(MorrowStatus.BadState, Throws<MorrowException>(() => instance.Resume(vm)).Status);
        instance.Start(vm, "explode", ["x"]);
        var pending = instance.Resume(vm).HostCall;
        Equal(MorrowStatus.InvalidArgument, Throws<MorrowException>(() => instance.Resume(vm)).Status);
        instance.Cancel(vm);
        Equal("x", pending.Arguments[0].AsString());
        Equal(MorrowStatus.BadState, Throws<MorrowException>(() => instance.Provide(vm, 1L)).Status);
        Equal(7L, instance.Call(vm, "spin", [7]).Value.AsInt());
    }

    private static void ResourceTraps()
    {
        using var program = CompilePlugin();
        using var linker = DeferredLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        var outOfFuel = Throws<MorrowTrapException>(() => instance.Call(vm, "spin", [1000],
            new MorrowLimits(100, 1024 * 1024, 64), sliceFuel: 3));
        Equal(MorrowTrapKind.OutOfFuel, outOfFuel.Kind);
        Equal(100UL, outOfFuel.FuelUsed);
        var outOfMemory = Throws<MorrowTrapException>(() => instance.Call(vm, "grow", [1000],
            new MorrowLimits(100_000, 128, 64)));
        Equal(MorrowTrapKind.OutOfMemory, outOfMemory.Kind);
        Equal(MorrowTrapKind.DivisionByZero,
            Throws<MorrowTrapException>(() => instance.Call(vm, "divide", [0])).Kind);
    }

    private static void RecordAndReplay()
    {
        var seen = new List<string>();
        using var program = CompilePlugin();
        using var linker = SyncLinker(seen);
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        Equal<string?>(null, vm.TakeTranscriptJson());
        vm.SetRecording(true);
        var outcome = instance.Call(vm, "sum", SumArgs);
        var transcript = vm.TakeTranscriptJson() ?? throw new InvalidOperationException("No recorded transcript.");
        Equal<string?>(null, vm.TakeTranscriptJson());

        using var replay = JsonDocument.Parse(program.ReplayJson(transcript));
        var report = replay.RootElement;
        Equal(true, report.GetProperty("ok").GetBoolean());
        Equal("sum", report.GetProperty("export").GetString());
        Equal(3, report.GetProperty("calls").GetInt32());
        Equal(42L, report.GetProperty("outcome").GetProperty("value").GetInt64());
        Equal(outcome.Stats.FuelUsed, report.GetProperty("fuel_used").GetUInt64());
        Equal(outcome.Stats.MemPeak, report.GetProperty("mem_peak").GetUInt64());
        Equal(3, seen.Count);

        var altered = transcript.Replace("\"extern\":\"host.log\"", "\"extern\":\"host.other\"");
        var failure = Throws<MorrowException>(() => program.ReplayJson(altered));
        Equal(MorrowStatus.BadState, failure.Status);
        Check(failure.Message.Contains("host call #0 diverged"), "Replay omitted the reason for divergence.");
        Equal(MorrowStatus.InvalidArgument, Throws<MorrowException>(() => program.ReplayJson("{")).Status);
    }

    private static void RecordTrapAndCancel()
    {
        using var program = CompilePlugin();
        using var linker = DeferredLinker();
        using var instance = linker.Instantiate(program);
        using var vm = new Vm();
        vm.SetRecording(true);
        instance.Start(vm, "explode", ["x"]);
        Equal(StepKind.HostCall, instance.Resume(vm).Kind);
        Throws<MorrowTrapException>(() => instance.ProvideError(vm, "recorded failure"));
        instance.Start(vm, "explode", ["second"]);
        Equal(StepKind.HostCall, instance.Resume(vm).Kind);
        instance.Cancel(vm);

        var transcript = vm.TakeTranscriptJson() ?? throw new InvalidOperationException("No trap transcript.");
        using var replay = JsonDocument.Parse(program.ReplayJson(transcript));
        var outcome = replay.RootElement.GetProperty("outcome");
        Equal("HostError", outcome.GetProperty("trap").GetString());
        Equal("recorded failure", outcome.GetProperty("message").GetString());

        vm.SetRecording(false);
        instance.Call(vm, "spin", [1]);
        Equal<string?>(null, vm.TakeTranscriptJson());
    }
}
