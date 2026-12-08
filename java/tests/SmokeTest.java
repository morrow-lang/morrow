import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.concurrent.CancellationException;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Executor;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import org.morrowlang.CompileException;
import org.morrowlang.HostCallException;
import org.morrowlang.Instance;
import org.morrowlang.Limits;
import org.morrowlang.Linker;
import org.morrowlang.Morrow;
import org.morrowlang.MorrowException;
import org.morrowlang.MorrowValue;
import org.morrowlang.Outcome;
import org.morrowlang.Program;
import org.morrowlang.SourceSet;
import org.morrowlang.Status;
import org.morrowlang.StepResult;
import org.morrowlang.TrapException;
import org.morrowlang.TrapKind;
import org.morrowlang.Vm;

/**
 * Zero-dependency smoke tests for the Morrow Java binding.
 *
 * <p>Run from the repository root after {@code cargo build -p morrow-ffi}:
 *
 * <pre>
 * javac --release 22 -Xlint:all -Werror -d /tmp/morrow-java-build \
 *     java/src/org/morrowlang/*.java java/tests/SmokeTest.java
 * MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" \
 *     java --enable-native-access=ALL-UNNAMED -cp /tmp/morrow-java-build SmokeTest
 * </pre>
 */
public final class SmokeTest {
    private SmokeTest() {}

    static final String HOST_IFACE = """
            pub extern fn lookup(key: String) -> Int
            pub extern fn log(msg: String) -> Unit
            pub extern fn fail(msg: String) -> Int
            """;

    static final String PLUGIN = """
            import host

            pub fn sum(a: String, b: String) -> Int {
                host.log(a)
                host.lookup(a) + host.lookup(b)
            }

            pub fn explode(msg: String) -> Int {
                host.fail(msg)
            }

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
            """;

    static final String VALUES = """
            pub record Point {
                x: Int,
                y: Float,
            }

            pub enum Shape {
                Circle(Float),
                Dot,
            }

            pub record All {
                unit: Unit,
                flag: Bool,
                count: Int,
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
                good: Result<Int, String>,
                outcome: Result<Int, String>,
            }

            pub fn echo(a: All) -> All {
                a
            }

            pub fn echo_unit(u: Unit) -> Unit {
                u
            }

            pub fn echo_opt(o: Option<Unit>) -> Option<Unit> {
                o
            }

            pub fn echo_int(n: Int) -> Int {
                n
            }

            pub fn echo_bool(b: Bool) -> Bool {
                b
            }
            """;

    // ---------------------------------------------------------------------------------------
    // Tiny test runner
    // ---------------------------------------------------------------------------------------

    @FunctionalInterface
    interface Body {
        void run() throws Exception;
    }

    private static int passed;
    private static final List<String> FAILED = new ArrayList<>();

    static void test(String name, Body body) {
        try {
            body.run();
            passed++;
            System.out.println("ok   " + name);
        } catch (Throwable t) {
            FAILED.add(name);
            System.out.println("FAIL " + name);
            t.printStackTrace(System.out);
        }
    }

    static void check(boolean condition, String what) {
        if (!condition) {
            throw new AssertionError("expected " + what);
        }
    }

    static void eq(Object expected, Object actual) {
        if (!Objects.equals(expected, actual)) {
            throw new AssertionError("expected <" + expected + "> but was <" + actual + ">");
        }
    }

    static <T extends Throwable> T raises(Class<T> type, Body body) {
        try {
            body.run();
        } catch (Throwable t) {
            if (type.isInstance(t)) {
                return type.cast(t);
            }
            throw new AssertionError("expected " + type.getSimpleName() + " but got " + t, t);
        }
        throw new AssertionError("expected " + type.getSimpleName() + " but nothing was thrown");
    }

    static Throwable rootCause(Throwable t) {
        while ((t instanceof ExecutionException || t instanceof java.util.concurrent.CompletionException)
                && t.getCause() != null) {
            t = t.getCause();
        }
        return t;
    }

    // ---------------------------------------------------------------------------------------
    // Fixtures
    // ---------------------------------------------------------------------------------------

    static Program compilePlugin() {
        try (SourceSet sources = SourceSet.of(Map.of("host", HOST_IFACE, "plugin", PLUGIN))) {
            return sources.compile("plugin");
        }
    }

    static Linker deferringLinker() {
        return new Linker().defer("host.lookup").defer("host.log").defer("host.fail");
    }

    static MorrowValue.IntVal i(long v) {
        return MorrowValue.of(v);
    }

    static MorrowValue.StringVal s(String v) {
        return MorrowValue.of(v);
    }

    static long lookupValue(List<MorrowValue> args) {
        return ((MorrowValue.StringVal) args.get(0)).value().equals("a") ? 10 : 32;
    }

    /** A linker with sync log/lookup and fail raising HostCallException. */
    static Linker syncLinker(List<String> trace) {
        Linker linker = new Linker();
        linker.bind("host.log", args -> {
            trace.add("log:" + ((MorrowValue.StringVal) args.get(0)).value());
            return MorrowValue.UNIT;
        });
        linker.bind("host.lookup", args -> {
            trace.add("lookup:" + ((MorrowValue.StringVal) args.get(0)).value());
            return i(lookupValue(args));
        });
        linker.bind("host.fail", args -> {
            throw new HostCallException(((MorrowValue.StringVal) args.get(0)).value());
        });
        return linker;
    }

    // ---------------------------------------------------------------------------------------
    // Tests
    // ---------------------------------------------------------------------------------------

    public static void main(String[] args) throws Exception {
        test("abi version", () -> {
            eq(1, Morrow.abiVersion());
            eq(1, Morrow.ABI_VERSION);
        });

        test("compile diagnostics json", () -> {
            try (SourceSet sources = new SourceSet()) {
                sources.add("main", "pub fn main() -> Int {\n    false\n}\n");
                MorrowException bad = raises(MorrowException.class, () -> sources.add("bad", new byte[] {(byte) 0xff}));
                eq(Status.UTF8, bad.status());
                CompileException err = raises(CompileException.class, () -> sources.compile("main"));
                eq(Status.COMPILE, err.status());
                check(err.diagnosticsJson().contains("\"ok\":false"), "ok:false in " + err.diagnosticsJson());
                check(err.diagnosticsJson().contains("\"line\":2"), "line:2 in " + err.diagnosticsJson());
                check(err.diagnosticCount() >= 1, "at least one diagnostic");
            }
        });

        test("closed handles are idempotent and rejected", () -> {
            SourceSet sources = new SourceSet();
            sources.close();
            sources.close();
            MorrowException e = raises(MorrowException.class, () -> sources.add("main", ""));
            eq(Status.INVALID_ARG, e.status());
            Vm vm = new Vm();
            vm.close();
            vm.close();
            vm.cancel();
        });

        test("Cleaner backstop frees unclosed handles", () -> {
            for (int n = 0; n < 2_000; n++) {
                new SourceSet().add("m", "pub fn f() -> Int {\n    1\n}\n");
                new Vm();
                new Linker().defer("host.x");
            }
            System.gc();
            Thread.sleep(50);
        });

        test("loadLibrary after first use rejects a different path", () -> {
            raises(
                    IllegalStateException.class,
                    () -> Morrow.loadLibrary(java.nio.file.Path.of("/nonexistent/libmorrow_ffi.so")));
        });

        try (SourceSet sources = SourceSet.of(Map.of("main", VALUES));
                Program program = sources.compile("main");
                Linker linker = new Linker();
                Instance instance = linker.instantiate(program);
                Vm vm = new Vm()) {
            valueTests(instance, vm);
        }

        test("bytecode .mrb roundtrip", () -> {
            byte[] image;
            try (SourceSet sources = SourceSet.of(Map.of("main", "pub fn main() -> Int {\n    6 * 7\n}\n"));
                    Program program = sources.compile("main")) {
                image = program.encode();
            }
            MorrowException bad = raises(
                    MorrowException.class, () -> Program.load(Arrays.copyOf(image, image.length / 2)).close());
            eq(Status.BAD_BYTECODE, bad.status());
            try (Program reloaded = Program.load(image);
                    Linker linker = new Linker();
                    Instance instance = linker.instantiate(reloaded)) {
                check(reloaded.logicalSize() > 0, "positive logical size");
                check(Arrays.equals(image, reloaded.encode()), "identical re-encoded image");
                eq(i(42), instance.call("main").value());
                MorrowException missing = raises(MorrowException.class, () -> instance.call("missing"));
                eq(Status.NOT_FOUND, missing.status());
            }
        });

        test("schemaJson and exportReachesJson", () -> {
            try (Program program = compilePlugin()) {
                eq("[\"host.log\",\"host.lookup\"]", program.exportReachesJson("sum"));
                eq("[]", program.exportReachesJson("spin"));
                MorrowException missing = raises(MorrowException.class, () -> program.exportReachesJson("missing"));
                eq(Status.NOT_FOUND, missing.status());
                String schema = program.schemaJson();
                check(schema.contains("\"schema_version\":1"), "schema_version in " + schema);
                check(
                        schema.contains("{\"name\":\"host.lookup\",\"params\":[\"String\"],\"returns\":\"Int\"}"),
                        "host.lookup extern in " + schema);
                check(schema.contains("\"may_call\":[\"host.log\",\"host.lookup\"]"), "sum may_call in " + schema);
            }
        });

        try (Program program = compilePlugin()) {
            hostTests(program);
            asyncTests(program);
            steppedTests(program);
            virtualThreadTests(program);
        }

        System.out.println();
        System.out.println(passed + " passed, " + FAILED.size() + " failed");
        if (!FAILED.isEmpty()) {
            System.out.println("failed: " + FAILED);
            System.exit(1);
        }
    }

    static void valueTests(Instance instance, Vm vm) {
        Map<MorrowValue.MapKey, MorrowValue> ids = new LinkedHashMap<>();
        ids.put(MorrowValue.MapKey.of(7), s("seven"));
        ids.put(MorrowValue.MapKey.of(1), s("one"));
        MorrowValue all = MorrowValue.record(
                "All",
                MorrowValue.UNIT,
                MorrowValue.of(true),
                i(-9),
                MorrowValue.of(2.5),
                s("java ✓ ünïcode 🚀"),
                MorrowValue.list(s("a"), s("b")),
                MorrowValue.map(ids),
                MorrowValue.map(Map.of(MorrowValue.MapKey.of("x"), i(1))),
                MorrowValue.record("Point", i(1), MorrowValue.of(0.5)),
                MorrowValue.variant("Shape", "Circle", MorrowValue.of(1.5)),
                MorrowValue.variant("Shape", "Dot"),
                MorrowValue.some(i(3)),
                MorrowValue.none(),
                MorrowValue.ok(i(5)),
                MorrowValue.err(s("nope")));

        test("all value types roundtrip", () -> {
            String expected = "All((), true, -9, 2.5, \"java ✓ ünïcode 🚀\", [\"a\", \"b\"], [1: \"one\", 7: \"seven\"], "
                    + "[\"x\": 1], Point(1, 0.5), Shape::Circle(1.5), Shape::Dot, Some(3), None, Ok(5), Err(\"nope\"))";
            eq(expected, Morrow.canonical(all));
            MorrowValue back = instance.call(vm, "echo", List.of(all), null).value();
            eq(all, back);
            eq(expected, Morrow.canonical(back));
            MorrowValue.RecordVal rec = (MorrowValue.RecordVal) back;
            eq("All", rec.typeName());
            // Maps read back iterate in key order.
            MorrowValue.MapVal idsBack = (MorrowValue.MapVal) rec.fields().get(6);
            eq(List.of(MorrowValue.MapKey.of(1), MorrowValue.MapKey.of(7)), new ArrayList<>(idsBack.entries().keySet()));
            check(rec.fields().get(11) instanceof MorrowValue.OptionVal, "Option maps to OptionVal");
            check(rec.fields().get(14) instanceof MorrowValue.ResultVal r && !r.isOk(), "Err maps to ResultVal");
            check(rec.fields().get(9) instanceof MorrowValue.VariantVal, "user enum maps to VariantVal");
            eq(15, rec.fields().size());
            eq(15, describeAll(rec.fields()).size());
        });

        test("Int bounds Long.MIN_VALUE and Long.MAX_VALUE", () -> {
            eq(i(Long.MAX_VALUE), instance.call(vm, "echo_int", List.of(i(Long.MAX_VALUE)), null).value());
            eq(i(Long.MIN_VALUE), instance.call(vm, "echo_int", List.of(i(Long.MIN_VALUE)), null).value());
        });

        test("Bool is not Int and Unit is not None", () -> {
            eq(MorrowValue.of(true), instance.call(vm, "echo_bool", List.of(MorrowValue.of(true)), null).value());
            eq(MorrowValue.of(false), instance.call(vm, "echo_bool", List.of(MorrowValue.of(false)), null).value());
            TrapException t = raises(
                    TrapException.class, () -> instance.call(vm, "echo_int", List.of(MorrowValue.of(true)), null));
            eq(TrapKind.HOST_TYPE_MISMATCH, t.kind());
            eq(MorrowValue.UNIT, instance.call(vm, "echo_unit", List.of(MorrowValue.UNIT), null).value());
            eq(MorrowValue.none(), instance.call(vm, "echo_opt", List.of(MorrowValue.none()), null).value());
            eq(
                    MorrowValue.some(MorrowValue.UNIT),
                    instance.call(vm, "echo_opt", List.of(MorrowValue.some(MorrowValue.UNIT)), null).value());
            TrapException u = raises(
                    TrapException.class, () -> instance.call(vm, "echo_opt", List.of(MorrowValue.UNIT), null));
            eq(TrapKind.HOST_TYPE_MISMATCH, u.kind());
        });

        test("rejected inputs", () -> {
            raises(IllegalArgumentException.class, () -> MorrowValue.of(Double.NaN));
            raises(IllegalArgumentException.class, () -> MorrowValue.of(Double.POSITIVE_INFINITY));
            Map<MorrowValue.MapKey, MorrowValue> mixed = new LinkedHashMap<>();
            mixed.put(MorrowValue.MapKey.of(1), s("a"));
            mixed.put(MorrowValue.MapKey.of("b"), s("c"));
            raises(IllegalArgumentException.class, () -> MorrowValue.map(mixed));
            raises(IllegalArgumentException.class, () -> Morrow.canonical(s("\udc80")));
            raises(MorrowException.class, () -> Morrow.canonical(MorrowValue.record("", i(1))));
            raises(NullPointerException.class, () -> MorrowValue.list(Collections.singletonList(null)));
        });
    }

    /** Exhaustive switch over the sealed hierarchy: no default branch. */
    static List<String> describeAll(List<MorrowValue> values) {
        List<String> out = new ArrayList<>();
        for (MorrowValue v : values) {
            out.add(switch (v) {
                case MorrowValue.UnitVal u -> "unit";
                case MorrowValue.BoolVal b -> "bool";
                case MorrowValue.IntVal n -> "int";
                case MorrowValue.FloatVal f -> "float";
                case MorrowValue.StringVal str -> "string";
                case MorrowValue.ListVal l -> "list";
                case MorrowValue.MapVal m -> "map";
                case MorrowValue.OptionVal o -> "option";
                case MorrowValue.ResultVal r -> "result";
                case MorrowValue.RecordVal r -> "record";
                case MorrowValue.VariantVal e -> "variant";
            });
        }
        return out;
    }

    static void hostTests(Program program) {
        test("link errors", () -> {
            try (Linker empty = new Linker()) {
                eq(Status.LINK, raises(MorrowException.class, () -> empty.instantiate(program)).status());
            }
            try (Linker linker = syncLinker(new ArrayList<>())) {
                eq(
                        Status.LINK,
                        raises(MorrowException.class, () -> linker.bind("host.fail", a -> i(0))).status());
            }
        });

        test("sync host calls", () -> {
            List<String> trace = new ArrayList<>();
            try (Linker linker = syncLinker(trace); Instance instance = linker.instantiate(program)) {
                Outcome out = instance.call("sum", s("a"), s("b"));
                eq(i(42), out.value());
                eq(List.of("log:a", "lookup:a", "lookup:b"), trace);
                check(out.stats().fuelUsed() > 0, "fuel used");
            }
        });

        test("host error becomes HostError trap and VM is reusable", () -> {
            try (Linker linker = syncLinker(new ArrayList<>());
                    Instance instance = linker.instantiate(program);
                    Vm vm = new Vm()) {
                TrapException t = raises(
                        TrapException.class, () -> instance.call(vm, "explode", List.of(s("disk on fire")), null));
                eq(TrapKind.HOST_ERROR, t.kind());
                eq("disk on fire", t.message());
                check(t.json().contains("\"trap\":\"HostError\""), "HostError json");
                eq(i(42), instance.call(vm, "sum", List.of(s("a"), s("b")), null).value());
            }
        });

        test("unexpected host exception cancels and propagates", () -> {
            try (Linker linker = new Linker()) {
                linker.bind("host.log", a -> null);
                linker.bind("host.lookup", a -> {
                    throw new IllegalStateException("boom");
                });
                linker.defer("host.fail");
                try (Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                    IllegalStateException e = raises(
                            IllegalStateException.class, () -> instance.call(vm, "sum", List.of(s("a"), s("b")), null));
                    eq("boom", e.getMessage());
                    eq(Status.INVALID_ARG, raises(MorrowException.class, () -> vm.resume(1)).status());
                    TrapException unbound = raises(
                            TrapException.class, () -> instance.call(vm, "explode", List.of(s("x")), null));
                    check(unbound.message().contains("no host function bound for host.fail"), "unbound message");
                    eq(i(3), instance.call(vm, "spin", List.of(i(3)), null).value());
                }
            }
        });

        test("checked host exception is wrapped", () -> {
            try (Linker linker = new Linker()) {
                linker.bind("host.log", a -> {
                    throw new java.io.IOException("disk");
                });
                linker.defer("host.lookup").defer("host.fail");
                try (Instance instance = linker.instantiate(program)) {
                    MorrowException e = raises(MorrowException.class, () -> instance.call("sum", s("a"), s("b")));
                    check(e.getCause() instanceof java.io.IOException, "IOException cause");
                }
            }
        });

        test("wrong reply type traps", () -> {
            try (Linker linker = new Linker()) {
                linker.bind("host.lookup", a -> s("not an int"));
                linker.bind("host.log", a -> MorrowValue.UNIT);
                linker.defer("host.fail");
                try (Instance instance = linker.instantiate(program)) {
                    TrapException t = raises(TrapException.class, () -> instance.call("sum", s("a"), s("b")));
                    eq(TrapKind.HOST_TYPE_MISMATCH, t.kind());
                }
            }
        });
    }

    static void asyncTests(Program program) {
        ExecutorService pool = Executors.newFixedThreadPool(2);
        Executor delayed = CompletableFuture.delayedExecutor(5, TimeUnit.MILLISECONDS, pool);
        try {
            test("CompletableFuture async host calls", () -> {
                List<String> order = Collections.synchronizedList(new ArrayList<>());
                try (Linker linker = new Linker()) {
                    linker.bind("host.log", a -> {
                        order.add("log:" + ((MorrowValue.StringVal) a.get(0)).value());
                        return MorrowValue.UNIT;
                    });
                    linker.bindAsync("host.lookup", a -> CompletableFuture.supplyAsync(
                            () -> {
                                order.add("lookup:" + ((MorrowValue.StringVal) a.get(0)).value());
                                return i(lookupValue(a));
                            },
                            delayed));
                    linker.bindAsync("host.fail", a -> CompletableFuture.supplyAsync(
                            () -> {
                                throw new HostCallException(((MorrowValue.StringVal) a.get(0)).value());
                            },
                            delayed));
                    try (Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                        Outcome out = instance.callAsync(vm, "sum", List.of(s("a"), s("b")), null, 50, pool)
                                .get(10, TimeUnit.SECONDS);
                        eq(i(42), out.value());
                        eq(List.of("log:a", "lookup:a", "lookup:b"), order);

                        ExecutionException ex = raises(
                                ExecutionException.class,
                                () -> instance.callAsync(vm, "explode", List.of(s("async fire")), null, 50, pool)
                                        .get(10, TimeUnit.SECONDS));
                        TrapException t = (TrapException) rootCause(ex);
                        eq(TrapKind.HOST_ERROR, t.kind());
                        eq("async fire", t.message());

                        // The synchronous driver joins async host functions.
                        eq(i(42), instance.call(vm, "sum", List.of(s("b"), s("a")), null).value());

                        // Fresh-VM convenience on virtual threads.
                        eq(i(42), instance.callAsync("sum", List.of(s("a"), s("b"))).get(10, TimeUnit.SECONDS).value());

                        // Sliced async run gives the same stats as a blocking run.
                        Outcome blocking = instance.call(vm, "spin", List.of(i(200)), null);
                        Outcome sliced = instance.callAsync(vm, "spin", List.of(i(200)), null, 25, pool)
                                .get(10, TimeUnit.SECONDS);
                        eq(blocking, sliced);
                    }
                }
            });

            test("future.cancel(true) cancels the run mid host call", () -> {
                CountDownLatch reached = new CountDownLatch(1);
                CompletableFuture<MorrowValue> gate = new CompletableFuture<>();
                try (Linker linker = new Linker()) {
                    linker.bind("host.log", a -> MorrowValue.UNIT);
                    linker.bindAsync("host.lookup", a -> {
                        reached.countDown();
                        return gate;
                    });
                    linker.defer("host.fail");
                    try (Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                        CompletableFuture<Outcome> run =
                                instance.callAsync(vm, "sum", List.of(s("a"), s("b")), null, 10, pool);
                        check(reached.await(10, TimeUnit.SECONDS), "host call reached");
                        check(run.cancel(true), "cancel succeeded");
                        check(run.isCancelled(), "run is cancelled");
                        check(gate.isCancelled(), "pending host future is cancelled");
                        raises(CancellationException.class, run::join);
                        eq(Status.INVALID_ARG, raises(MorrowException.class, vm::pendingCall).status());
                        eq(i(5), instance.call(vm, "spin", List.of(i(5)), null).value());
                    }
                }
            });

            test("future.cancel(true) cancels a long sliced run", () -> {
                try (Linker linker = deferringLinker();
                        Instance instance = linker.instantiate(program);
                        Vm vm = new Vm()) {
                    CountDownLatch slicing = new CountDownLatch(3);
                    Executor counting = task -> {
                        slicing.countDown();
                        pool.execute(task);
                    };
                    CompletableFuture<Outcome> run = instance.callAsync(
                            vm, "spin", List.of(i(Long.MAX_VALUE)), Limits.DEFAULT.withFuel(-1L), 100, counting);
                    check(slicing.await(10, TimeUnit.SECONDS), "run is slicing");
                    check(run.cancel(true), "cancel succeeded");
                    raises(CancellationException.class, run::join);
                    eq(Status.INVALID_ARG, raises(MorrowException.class, () -> vm.resume(1)).status());
                    eq(i(7), instance.call(vm, "spin", List.of(i(7)), null).value());
                }
            });
        } finally {
            pool.shutdownNow();
        }
    }

    static void steppedTests(Program program) {
        test("raw stepped host calls", () -> {
            try (Linker linker = deferringLinker(); Vm vm = new Vm()) {
                Instance instance = linker.instantiate(program);
                vm.start(instance, "sum", s("a"), s("b"));
                eq(Status.REENTRANT, raises(MorrowException.class, () -> vm.start(instance, "sum", s("a"), s("b"))).status());
                // The run keeps its own reference to the instance.
                instance.close();
                List<String> calls = new ArrayList<>();
                StepResult step;
                while (!((step = vm.resume(1000)) instanceof StepResult.Done)) {
                    if (step instanceof StepResult.HostCall c) {
                        calls.add(c.name() + c.args());
                        if (c.name().equals("host.log")) {
                            check(vm.provide(MorrowValue.UNIT), "provide unit");
                        } else {
                            check(vm.provide(i(lookupValue(c.args()))), "provide int");
                        }
                    }
                }
                eq(i(42), ((StepResult.Done) step).value());
                eq(
                        List.of(
                                "host.log[StringVal[value=a]]",
                                "host.lookup[StringVal[value=a]]",
                                "host.lookup[StringVal[value=b]]"),
                        calls);
            }
        });

        test("provideError and reply type mismatch", () -> {
            try (Linker linker = deferringLinker(); Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                vm.start(instance, "sum", s("a"), s("b"));
                check(vm.resume() instanceof StepResult.HostCall, "host call");
                eq(Status.INVALID_ARG, raises(MorrowException.class, () -> vm.resume(1)).status());
                check(!vm.provideError("log is full"), "provideError returns false");
                TrapException t = raises(TrapException.class, () -> vm.resume(1));
                eq(TrapKind.HOST_ERROR, t.kind());
                eq("log is full", t.message());

                vm.start(instance, "sum", s("a"), s("b"));
                check(vm.resume() instanceof StepResult.HostCall, "host call");
                check(!vm.provide(MorrowValue.of(true)), "mismatched provide returns false");
                eq(TrapKind.HOST_TYPE_MISMATCH, raises(TrapException.class, () -> vm.resume(1)).kind());
            }
        });

        test("stepped slicing parity across slice sizes", () -> {
            try (Linker linker = deferringLinker(); Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                Limits limits = Limits.DEFAULT;
                Outcome blocking = instance.call(vm, "grow", List.of(i(120)), limits);
                for (long slice : new long[] {1, 7, 40, 1000, Morrow.UNLIMITED_SLICE}) {
                    vm.start(instance, "grow", List.of(i(120)), limits);
                    int slices = 0;
                    StepResult step;
                    do {
                        slices++;
                        step = vm.resume(slice);
                    } while (step instanceof StepResult.Yielded);
                    StepResult.Done done = (StepResult.Done) step;
                    eq(blocking.value(), done.value());
                    eq(blocking.stats(), done.stats());
                    if (slice == 1) {
                        check(slices > 100, "many slices at size 1, got " + slices);
                    }
                    eq(blocking, instance.call(vm, "grow", List.of(i(120)), limits, slice));
                }
            }
        });

        test("cancel mid-run", () -> {
            try (Linker linker = deferringLinker(); Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                vm.start(instance, "spin", i(250));
                check(vm.resume(5) instanceof StepResult.Yielded, "yielded");
                vm.cancel();
                eq(Status.INVALID_ARG, raises(MorrowException.class, () -> vm.resume(5)).status());
                vm.start(instance, "sum", s("a"), s("b"));
                check(vm.resume() instanceof StepResult.HostCall, "host call");
                vm.cancel();
                raises(MorrowException.class, vm::pendingCall);
                eq(i(250), instance.call(vm, "spin", List.of(i(250)), null).value());
            }
        });

        test("OutOfFuel and OutOfMemory traps", () -> {
            try (Linker linker = deferringLinker(); Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                Outcome ok = instance.call(vm, "spin", List.of(i(300)), Limits.DEFAULT);
                long budget = ok.stats().fuelUsed() - 1;
                TrapException fuel = raises(
                        TrapException.class,
                        () -> instance.call(vm, "spin", List.of(i(300)), Limits.DEFAULT.withFuel(budget)));
                eq(TrapKind.OUT_OF_FUEL, fuel.kind());
                eq(budget, fuel.fuelUsed());
                check(fuel.json().contains("\"trap\":\"OutOfFuel\""), "OutOfFuel json");

                Outcome grown = instance.call(vm, "grow", List.of(i(300)), Limits.DEFAULT);
                eq(300, ((MorrowValue.ListVal) grown.value()).items().size());
                TrapException mem = raises(
                        TrapException.class,
                        () -> instance.call(
                                vm,
                                "grow",
                                List.of(i(300)),
                                Limits.DEFAULT.withMemoryBytes(grown.stats().memPeak() - 1)));
                eq(TrapKind.OUT_OF_MEMORY, mem.kind());
                check(mem.memPeak() <= grown.stats().memPeak(), "memPeak within budget");
            }
        });
    }

    static void virtualThreadTests(Program program) {
        test("virtual threads run isolated VMs concurrently", () -> {
            AtomicInteger hostCalls = new AtomicInteger();
            try (Linker linker = new Linker()) {
                linker.bind("host.log", a -> MorrowValue.UNIT);
                linker.bind("host.lookup", a -> {
                    hostCalls.incrementAndGet();
                    Thread.sleep(2); // Blocking host I/O unmounts the virtual thread.
                    return i(lookupValue(a));
                });
                linker.defer("host.fail");
                try (Instance instance = linker.instantiate(program)) {
                    int n = 16;
                    Outcome[] sums = new Outcome[n];
                    Outcome[] spins = new Outcome[n];
                    Throwable[] errors = new Throwable[n];
                    List<Thread> threads = new ArrayList<>();
                    for (int t = 0; t < n; t++) {
                        int id = t;
                        threads.add(Thread.ofVirtual().start(() -> {
                            try (Vm vm = new Vm()) {
                                check(Thread.currentThread().isVirtual(), "virtual thread");
                                sums[id] = instance.call(vm, "sum", List.of(s("a"), s("b")), null, 10);
                                spins[id] = instance.call(vm, "spin", List.of(i(100 + id)), null, 13);
                            } catch (Throwable e) {
                                errors[id] = e;
                            }
                        }));
                    }
                    for (Thread thread : threads) {
                        thread.join();
                    }
                    for (int t = 0; t < n; t++) {
                        if (errors[t] != null) {
                            throw new AssertionError("thread " + t + " failed", errors[t]);
                        }
                        eq(i(42), sums[t].value());
                        eq(sums[0].stats(), sums[t].stats());
                        eq(i(100 + t), spins[t].value());
                    }
                    eq(2 * n, hostCalls.get());
                }
            }
        });

        test("record and replay transcript", () -> {
            try (Linker linker = new Linker()) {
                linker.bind("host.log", args -> MorrowValue.unit());
                linker.bind("host.lookup", args -> i(lookupValue(args)));
                linker.defer("host.fail");
                try (Instance instance = linker.instantiate(program); Vm vm = new Vm()) {
                    eq(null, vm.takeTranscriptJson());
                    vm.setRecording(true);
                    Outcome out = instance.call(vm, "sum", List.of(s("a"), s("b")), null);
                    eq(i(42), out.value());
                    String transcript = vm.takeTranscriptJson();
                    check(transcript != null && transcript.contains("\"export\":\"sum\""), "transcript captured");
                    eq(null, vm.takeTranscriptJson());
                    String report = program.replayJson(transcript);
                    check(report.contains("\"ok\":true"), "replay report ok");
                }
            }
        });
    }
}
