using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using Kitchen;
using Morrow;

static class T
{
    static int failures;
    static void Check(bool ok, string what) { if (!ok) { failures++; Console.WriteLine("FAIL " + what); } }

    static Morrow.Program Load(string plugin)
    {
        using var set = new SourceSet();
        set.Add("kitchen", File.ReadAllText(Environment.GetEnvironmentVariable("KITCHEN_IFACE")!));
        set.Add("plugin", File.ReadAllText(plugin));
        return set.Compile("plugin");
    }

    static Item MakeItem(string cls = "k") => new Item(cls, 3, true, 2.5, new[] { "a" }, new Dictionary<string, long> { ["x"] = 1 },
        MorrowOption<MorrowOption<long>>.Some(MorrowOption<long>.None), MorrowOption<MorrowUnit>.None,
        new Dictionary<long, double> { [2] = 0.5 }, default, -1, "e", false, long.MinValue);

    class Host : IKitchenHost
    {
        public List<string> Logs = new();
        public MorrowResult<Item, string> Lookup(string key, long limit) =>
            key == "missing" ? MorrowResult<Item, string>.Err("no such key") : MorrowResult<Item, string>.Ok(MakeItem("k"));
        public void Log(string message) => Logs.Add(message);
        public MorrowOption<MorrowUnit> Nested(MorrowOption<MorrowOption<long>> value) =>
            value.IsSome && !value.Value.IsSome ? MorrowOption<MorrowUnit>.Some(default) : MorrowOption<MorrowUnit>.None;
        public IReadOnlyDictionary<string, long> Scores() => new Dictionary<string, long> { ["b"] = 2, ["a"] = 1 };
        public IReadOnlyList<Color> Paint(Color color, Shape shape) =>
            shape is Shape.Rect ? throw new MorrowHostException("no rectangles") : new[] { color, Color.Red };
    }

    class AsyncHost : IKitchenAsyncHost
    {
        readonly Host inner = new();
        public async Task<MorrowResult<Item, string>> LookupAsync(string key, long limit, CancellationToken ct) { await Task.Yield(); return inner.Lookup(key, limit); }
        public Task LogAsync(string message, CancellationToken ct) { inner.Log(message); return Task.CompletedTask; }
        public Task<MorrowOption<MorrowUnit>> NestedAsync(MorrowOption<MorrowOption<long>> value, CancellationToken ct) => Task.FromResult(inner.Nested(value));
        public Task<IReadOnlyDictionary<string, long>> ScoresAsync(CancellationToken ct) => Task.FromResult(inner.Scores());
        public Task<IReadOnlyList<Color>> PaintAsync(Color color, Shape shape, CancellationToken ct) =>
            Task.FromResult<IReadOnlyList<Color>>(new[] { color });
    }

    static async Task<int> Main()
    {
        var plugin = Environment.GetEnvironmentVariable("KITCHEN_PLUGIN")!;
        using var vm = new Vm();
        // Blocking.
        using (var program = Load(plugin))
        {
            var host = new Host();
            using var inst = KitchenBindings.Instantiate(program, host);
            var outcome = KitchenBindings.Run(inst, vm, MakeItem(), new Shape.Tagged(MakeItem(), new[] { "t" }));
            Check(outcome.IsOk, "run ok");
            var r = outcome.Value;
            Check(r.Color == Color.Blue, "color");
            Check(r.Big == long.MaxValue, "big");
            Check(r.Maybe.IsSome && !r.Maybe.Value.IsSome, "Some(None) preserved");
            Check(r.UnitOpt.IsSome, "unitOpt");
            Check(r.Nested.Count == 1 && r.Nested[0]["a"].Value == 1 && !r.Nested[0]["b"].IsSome, "nested");
            Check(r.Outcome.IsOk && r.Outcome.Value.Class == "k", "outcome");
            Check(r.Shape is Shape.Tagged t && t.Item2.Single() == "t" && t.Item1.With == long.MinValue, "tagged");
            Check(host.Logs.SequenceEqual(new[] { "run" }), "logs");
            foreach (var v in new[] { MorrowOption<MorrowOption<long>>.None, MorrowOption<MorrowOption<long>>.Some(MorrowOption<long>.None), MorrowOption<MorrowOption<long>>.Some(MorrowOption<long>.Some(7)) })
            {
                var e = KitchenBindings.Echo(inst, vm, v, Color.Green);
                Check(e.ToString() == v.ToString(), "echo " + v);
            }
            Check(KitchenBindings.Biggest(inst, vm) == long.MinValue, "biggest");
            KitchenBindings.Touch(inst, vm, default, MorrowOption<MorrowUnit>.Some(default));
            var missing = KitchenBindings.Run(inst, vm, MakeItem("missing"), new Shape.Empty());
            Check(!missing.Value.Outcome.IsOk && missing.Value.Outcome.Error == "no such key", "guest Err is a value");
            try
            {
                KitchenBindings.Run(inst, vm, MakeItem(), new Shape.Rect(1.0, 2.0));
                Check(false, "a host exception should trap");
            }
            catch (MorrowTrapException trap)
            {
                Check(trap.Kind == MorrowTrapKind.HostError, "host error trap kind");
            }
        }
        // Async.
        using (var program = Load(plugin))
        {
            using var inst = KitchenBindings.Instantiate(program, new AsyncHost());
            var outcome = await KitchenBindings.RunAsync(inst, vm, MakeItem(), new Shape.Rect(1.0, 2.0));
            Check(outcome.Value.Shape is Shape.Rect { Item1: 1.0, Item2: 2.0 }, "async rect");
        }
        // Stepped.
        using (var program = Load(plugin))
        {
            using var inst = KitchenBindings.InstantiateDeferred(program);
            var step = KitchenBindings.StartRun(inst, vm, MakeItem("s"), new Shape.Circle(1.5));
            var names = new List<string>();
            while (true)
            {
                step = step.Kind == StepKind.Yielded ? inst.Resume(vm) : step;
                if (step.Kind == StepKind.Done) break;
                if (step.Kind == StepKind.Yielded) continue;
                var call = KitchenBindings.DecodePendingCall(step.HostCall);
                names.Add(call.Name);
                step = call switch
                {
                    ExternCall.LogCall c => c.Provide(inst, vm),
                    ExternCall.LookupCall c => c.Provide(inst, vm, MorrowResult<Item, string>.Ok(MakeItem(c.Key))),
                    ExternCall.NestedCall c => c.Provide(inst, vm, MorrowOption<MorrowUnit>.None),
                    ExternCall.PaintCall c => c.Provide(inst, vm, new[] { c.Color }),
                    ExternCall.ScoresCall c => c.Provide(inst, vm, new Dictionary<string, long>()),
                    _ => throw new InvalidOperationException(),
                };
            }
            var result = KitchenBindings.DecodeRunReturn(step.Outcome.Value);
            Check(result.Value.Outcome.Value.Class == "s", "stepped outcome");
            Check(names.Count == 5, "stepped names " + string.Join(",", names));
        }
        // Verify rejects a mismatched plugin.
        var bad = Path.Combine(Path.GetTempPath(), "kitchen-bad.mr");
        File.WriteAllText(bad, "import kitchen\npub const VERSION: Int = 1\npub fn run(input: kitchen.Item, shape: kitchen.Shape) -> Int { 1 }\n");
        using (var program = Load(bad))
        {
            try { KitchenBindings.Verify(program); Check(false, "verify should throw"); }
            catch (MorrowException ex) { Check(ex.Status == MorrowStatus.Link && ex.Message.Contains("export `run`"), "verify status"); }
        }
        Console.WriteLine(failures == 0 ? "ALL PASS" : $"{failures} FAILURES");
        return failures == 0 ? 0 : 1;
    }
}
