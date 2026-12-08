/**
 * Smoke test suite for the Morrow D binding.
 *
 * Build and run from the repository root after `cargo build -p morrow-ffi`:
 *
 *   mise x ldc@1.43.0 -- ldc2 -Id/source \
 *     d/source/morrow/c.d d/source/morrow/package.d d/tests/smoke_test.d \
 *     target/debug/libmorrow_ffi.a -L-lpthread -L-ldl -L-lm \
 *     -of=/tmp/morrow_d_smoke && /tmp/morrow_d_smoke
 */
module smoke_test;

import morrow;
import std.algorithm.mutation : move;
import std.algorithm.searching : canFind;
import std.math : isNaN;
import std.stdio : writeln, writefln, stderr;

private int passed = 0;
private int failed = 0;

private void runTest(string name, void delegate() fn) {
    try {
        fn();
        passed++;
        writefln("  PASS: %s", name);
    } catch (Throwable ex) {
        failed++;
        stderr.writefln("  FAIL: %s -> %s", name, ex.msg);
    }
}

private void check(bool cond, string msg = "assertion failed", string file = __FILE__, size_t line = __LINE__) {
    if (!cond) {
        throw new Exception(msg, file, line);
    }
}

private Program compileModules(string[2][] modules, string root) {
    auto sources = SourceSet.create();
    foreach (m; modules) {
        sources.add(m[0], m[1]);
    }
    return sources.compile(root);
}

private immutable string HOST_IFACE = `
pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn fail(msg: String) -> Int
`;

private immutable string PLUGIN_SRC = `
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
`;

int main() {
    writeln("Running Morrow D binding smoke tests...");

    runTest("abi version", {
        check(abiVersion() == 1u, "abiVersion must equal 1");
        check(abiVersion() == MORROW_ABI_VERSION, "abiVersion must match MORROW_ABI_VERSION");
    });

    runTest("source set and compile diagnostics json", {
        auto sources = SourceSet.create();
        sources.add("main", "pub fn main() -> Int {\n    false\n}\n");

        // Invalid UTF-8 rejected.
        bool gotUtf8 = false;
        try {
            immutable ubyte[1] badBytes = [0xff];
            sources.add("bad", cast(const(char)[]) badBytes[]);
        } catch (MorrowException ex) {
            gotUtf8 = (ex.status == Status.utf8);
        }
        check(gotUtf8, "invalid UTF-8 must fail with Status.utf8");

        bool gotCompile = false;
        try {
            auto prog = sources.compile("main");
        } catch (MorrowException ex) {
            gotCompile = (ex.status == Status.compile)
                && ex.diagnosticsJson.canFind(`"ok":false`)
                && ex.diagnosticsJson.canFind(`"line":2`);
        }
        check(gotCompile, "compile error must return diagnostics JSON");
    });

    runTest("bytecode encode and decode roundtrip", {
        auto prog = compileModules([["main", "pub fn main() -> Int {\n    6 * 7\n}\n"]], "main");
        auto image = prog.encode();
        check(image.length > 0, "encoded bytecode must be non-empty");

        bool gotBad = false;
        try {
            auto broken = Program.load(image[0 .. image.length / 2]);
        } catch (MorrowException ex) {
            gotBad = (ex.status == Status.badBytecode);
        }
        check(gotBad, "truncated bytecode must fail with Status.badBytecode");

        auto reloaded = Program.load(image);
        check(reloaded.logicalSize() > 0, "logicalSize must be positive");

        auto linker = Linker.create();
        auto inst = linker.instantiate(reloaded);
        auto vm = Vm.create();
        auto outcome = vm.call(inst, "main");
        check(outcome.value.view.asInt() == 42, "expected 42");
        check(outcome.stats.fuelUsed > 0, "fuelUsed must be positive");

        bool gotNotFound = false;
        try {
            vm.call(inst, "missing");
        } catch (MorrowException ex) {
            gotNotFound = (ex.status == Status.notFound);
        }
        check(gotNotFound, "missing export must fail with Status.notFound");
    });

    runTest("schema and static reachability", {
        auto prog = compileModules([["host", HOST_IFACE], ["plugin", PLUGIN_SRC]], "plugin");

        auto sumReaches = prog.exportReachesJson("sum");
        check(sumReaches == `["host.log","host.lookup"]`, "unexpected reaches for sum: " ~ sumReaches);

        auto spinReaches = prog.exportReachesJson("spin");
        check(spinReaches == `[]`, "unexpected reaches for spin: " ~ spinReaches);

        bool gotNotFound = false;
        try {
            prog.exportReachesJson("missing");
        } catch (MorrowException ex) {
            gotNotFound = (ex.status == Status.notFound);
        }
        check(gotNotFound, "unknown export reachability must fail with Status.notFound");

        auto schema = prog.schemaJson();
        check(schema.canFind(`"schema_version":1`), "schema must include schema_version");
        check(schema.canFind(`"name":"host.lookup"`), "schema must include host.lookup");
        check(schema.canFind(`"name":"sum"`), "schema must include export sum");
    });

    runTest("value roundtrip across all types and i64 bounds", {
        immutable string src = `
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
    min_i: Int,
    max_i: Int,
    ratio: Float,
    name: String,
    tags: List<String>,
    ids: Map<Int, String>,
    names: Map<String, Int>,
    origin: Point,
    shape: Shape,
    some_v: Option<Int>,
    none_v: Option<Unit>,
    ok_v: Result<Int, String>,
    err_v: Result<Int, String>,
}

pub fn echo(a: All) -> All {
    a
}
`;
        auto prog = compileModules([["main", src]], "main");
        auto linker = Linker.create();
        auto inst = linker.instantiate(prog);
        auto vm = Vm.create();

        // Non-finite floats must fail.
        bool gotInf = false;
        try {
            auto bad = Value.floating(double.infinity);
        } catch (MorrowException ex) {
            gotInf = (ex.status == Status.nonFinite);
        }
        check(gotInf, "infinity must fail with Status.nonFinite");

        bool gotNan = false;
        try {
            auto bad = Value.floating(double.nan);
        } catch (MorrowException ex) {
            gotNan = (ex.status == Status.nonFinite);
        }
        check(gotNan, "NaN must fail with Status.nonFinite");

        auto tags = Value.list();
        tags.push(Value.stringVal("a"));
        tags.push(Value.stringVal("b"));

        auto ids = Value.map();
        ids.insert(7L, Value.stringVal("seven"));
        ids.insert(1L, Value.stringVal("one"));

        bool gotMixedKey = false;
        try {
            ids.insert("x", Value.unit());
        } catch (MorrowException ex) {
            gotMixedKey = (ex.status == Status.type);
        }
        check(gotMixedKey, "mixed map key types must fail with Status.type");

        auto names = Value.map();
        names.insert("x", Value.integer(1));

        Value[2] ptFields;
        ptFields[0] = Value.integer(1);
        ptFields[1] = Value.floating(0.5);
        auto point = Value.record("Point", ptFields[]);

        Value[1] circleFields;
        circleFields[0] = Value.floating(1.5);
        auto circle = Value.variant("Shape", "Circle", circleFields[]);

        Value[15] allFields;
        allFields[0] = Value.unit();
        allFields[1] = Value.boolean(true);
        allFields[2] = Value.integer(long.min);
        allFields[3] = Value.integer(long.max);
        allFields[4] = Value.floating(2.5);
        allFields[5] = Value.stringVal("dlang");
        allFields[6] = move(tags);
        allFields[7] = move(ids);
        allFields[8] = move(names);
        allFields[9] = move(point);
        allFields[10] = move(circle);
        allFields[11] = Value.some(Value.integer(3));
        allFields[12] = Value.none();
        allFields[13] = Value.ok(Value.integer(99));
        allFields[14] = Value.err(Value.stringVal("oops"));
        auto all = Value.record("All", allFields[]);

        auto expected = all.view.formatCanonical();
        auto cloned = all.view.clone();
        check(cloned.view.formatCanonical() == expected, "clone must preserve canonical form");

        auto outcome = vm.call(inst, "echo", [all.view]);
        auto r = outcome.value.view;
        check(r.formatCanonical() == expected, "roundtrip canonical mismatch");
        check(r.kind() == ValueKind.record, "expected record");
        check(r.typeName() == "All", "expected type All");
        check(r.length() == 15, "expected 15 fields");
        check(r.field(0).kind() == ValueKind.unit, "field 0 unit");
        check(r.field(1).asBool() == true, "field 1 bool");
        check(r.field(2).asInt() == long.min, "field 2 i64 min");
        check(r.field(3).asInt() == long.max, "field 3 i64 max");
        check(r.field(4).asFloat() == 2.5, "field 4 float");
        check(r.field(5).asStr() == "dlang", "field 5 string");
        check(r.field(6).length() == 2, "field 6 list len");
        check(r.field(6).at(0).asStr() == "a", "field 6[0]");
        check(r.field(6).at(1).asStr() == "b", "field 6[1]");
        check(!r.field(6).at(2).valid, "field 6[2] out of range");

        auto e0 = r.field(7).mapEntry(0);
        auto e1 = r.field(7).mapEntry(1);
        check(!e0.key.isString && e0.key.intKey == 1 && e0.value.asStr() == "one", "int map entry 0");
        check(!e1.key.isString && e1.key.intKey == 7 && e1.value.asStr() == "seven", "int map entry 1");

        auto s0 = r.field(8).mapEntry(0);
        check(s0.key.isString && s0.key.strKey == "x" && s0.value.asInt() == 1, "str map entry 0");

        check(r.field(9).typeName() == "Point", "nested record type");
        check(r.field(10).variantName() == "Circle", "variant Circle");
        check(r.field(10).field(0).asFloat() == 1.5, "variant Circle payload");
        check(r.field(11).variantName() == "Some" && r.field(11).field(0).asInt() == 3, "Option Some");
        check(r.field(12).variantName() == "None", "Option None");
        check(r.field(13).variantName() == "Ok" && r.field(13).field(0).asInt() == 99, "Result Ok");
        check(r.field(14).variantName() == "Err" && r.field(14).field(0).asStr() == "oops", "Result Err");
    });

    runTest("deferred host calls, stepped execution, provide_error, cancel", {
        auto prog = compileModules([["host", HOST_IFACE], ["plugin", PLUGIN_SRC]], "plugin");
        auto linker = Linker.create();
        linker.deferExtern("host.lookup");
        linker.deferExtern("host.log");
        linker.deferExtern("host.fail");

        auto inst = linker.instantiate(prog);
        auto vm = Vm.create();

        // Stepped fuel slicing matches blocking call.
        auto n = Value.integer(250);
        auto lim = Limits();
        auto blocking = vm.call(inst, "spin", [n.view], &lim);

        vm.start(inst, "spin", [n.view], &lim);
        size_t slices = 0;
        StepResult doneStep;
        while (true) {
            slices++;
            auto step = vm.resume(40);
            if (step.kind == StepKind.yielded) {
                continue;
            }
            check(step.kind == StepKind.done, "expected done");
            doneStep = move(step);
            break;
        }
        check(slices > 5, "expected multiple slices");
        check(doneStep.value.view.asInt() == 250, "spin result mismatch");
        check(doneStep.stats.fuelUsed == blocking.stats.fuelUsed, "sliced fuel mismatch");
        check(doneStep.stats.memPeak == blocking.stats.memPeak, "sliced memPeak mismatch");

        // Deferred host call loop.
        auto a = Value.stringVal("a");
        auto b = Value.stringVal("b");
        vm.start(inst, "sum", [a.view, b.view]);
        size_t logs = 0;
        size_t lookups = 0;
        long sumVal = 0;
        while (true) {
            auto step = vm.resume(1000);
            if (step.kind == StepKind.yielded) {
                continue;
            } else if (step.kind == StepKind.hostCall) {
                if (step.hostCall.name == "host.log") {
                    logs++;
                    check(vm.provide(Value.unit(), 0) == Status.ok, "provide unit");
                } else {
                    check(step.hostCall.name == "host.lookup", "unexpected host call");
                    lookups++;
                    auto key = step.hostCall.args[0].view.asStr();
                    check(vm.provide(Value.integer(key == "a" ? 10 : 32), 0) == Status.ok, "provide int");
                }
            } else {
                sumVal = step.value.view.asInt();
                break;
            }
        }
        check(logs == 1 && lookups == 2 && sumVal == 42, "deferred sum failed");

        // provideError causes HostError trap on next resume.
        vm.start(inst, "sum", [a.view, b.view]);
        auto s1 = vm.resume();
        check(s1.kind == StepKind.hostCall, "expected hostCall");
        check(vm.provideError("log is full") == Status.trap, "provideError must return Status.trap");
        bool gotHostErr = false;
        try {
            vm.resume(1);
        } catch (MorrowException ex) {
            gotHostErr = ex.hasTrap
                && ex.trap.kind == TrapKind.hostError
                && ex.trap.message == "log is full";
        }
        check(gotHostErr, "expected HostError trap");

        // Wrong reply type traps with HostTypeMismatch.
        vm.start(inst, "sum", [a.view, b.view]);
        auto s2 = vm.resume();
        check(s2.kind == StepKind.hostCall, "expected hostCall");
        check(vm.provide(Value.boolean(true), 0) == Status.trap, "wrong reply type must return trap");
        bool gotTypeMismatch = false;
        try {
            vm.resume(1);
        } catch (MorrowException ex) {
            gotTypeMismatch = ex.hasTrap && ex.trap.kind == TrapKind.hostTypeMismatch;
        }
        check(gotTypeMismatch, "expected HostTypeMismatch trap");

        // cancel abandons active run.
        vm.start(inst, "sum", [a.view, b.view]);
        auto s3 = vm.resume();
        check(s3.kind == StepKind.hostCall, "expected hostCall");
        vm.cancel();
        bool gotAfterCancel = false;
        try {
            vm.pendingCall();
        } catch (MorrowException ex) {
            gotAfterCancel = (ex.status == Status.invalidArg);
        }
        check(gotAfterCancel, "pendingCall after cancel must fail");
    });

    runTest("bound D delegates without C callbacks", {
        auto prog = compileModules([["host", HOST_IFACE], ["plugin", PLUGIN_SRC]], "plugin");
        auto linker = Linker.create();
        size_t calls = 0;
        linker.bind("host.log", (const(ValueRef)[] args) {
            calls++;
            return Value.unit();
        });
        linker.bind("host.lookup", (const(ValueRef)[] args) {
            calls++;
            return Value.integer(args[0].asStr() == "a" ? 10 : 32);
        });
        linker.bind("host.fail", (const(ValueRef)[] args) {
            throw new HostCallException(args[0].asStr());
            return Value.unit();
        });

        auto inst = linker.instantiate(prog);
        auto vm = Vm.create();
        auto a = Value.stringVal("a");
        auto b = Value.stringVal("b");
        auto outcome = vm.call(inst, "sum", [a.view, b.view]);
        check(outcome.value.view.asInt() == 42, "bound sum must be 42");
        check(calls == 3, "expected 3 host calls");

        auto msg = Value.stringVal("disk on fire");
        bool gotHostErr = false;
        try {
            vm.call(inst, "explode", [msg.view]);
        } catch (MorrowException ex) {
            gotHostErr = ex.hasTrap
                && ex.trap.kind == TrapKind.hostError
                && ex.trap.message == "disk on fire"
                && ex.trap.json.canFind(`"trap":"HostError"`);
        }
        check(gotHostErr, "bound delegate error must trap with HostError");
    });

    runTest("limits and traps (OutOfFuel, OutOfMemory, stats)", {
        auto prog = compileModules([["host", HOST_IFACE], ["plugin", PLUGIN_SRC]], "plugin");
        auto linker = Linker.create();
        linker.deferExtern("host.lookup");
        linker.deferExtern("host.log");
        linker.deferExtern("host.fail");
        auto inst = linker.instantiate(prog);
        auto vm = Vm.create();

        auto n = Value.integer(300);
        auto lim = Limits();
        auto okSpin = vm.call(inst, "spin", [n.view], &lim);
        auto exactFuel = okSpin.stats.fuelUsed;
        check(exactFuel > 0, "exactFuel must be positive");

        auto tightFuel = Limits(exactFuel - 1, lim.memoryBytes, lim.callDepth);
        bool gotOOF = false;
        try {
            vm.call(inst, "spin", [n.view], &tightFuel);
        } catch (MorrowException ex) {
            gotOOF = ex.hasTrap
                && ex.trap.kind == TrapKind.outOfFuel
                && ex.trap.stats.fuelUsed == exactFuel - 1
                && ex.trap.json.canFind(`"trap":"OutOfFuel"`);
        }
        check(gotOOF, "expected OutOfFuel trap with exact fuelUsed");

        auto okGrow = vm.call(inst, "grow", [n.view], &lim);
        check(okGrow.value.view.length() == 300, "grow length must be 300");
        auto peakMem = okGrow.stats.memPeak;
        check(peakMem > 0, "memPeak must be positive");

        auto tightMem = Limits(lim.fuel, peakMem - 1, lim.callDepth);
        bool gotOOM = false;
        try {
            vm.call(inst, "grow", [n.view], &tightMem);
        } catch (MorrowException ex) {
            gotOOM = ex.hasTrap && ex.trap.kind == TrapKind.outOfMemory;
        }
        check(gotOOM, "expected OutOfMemory trap");
    });

    runTest("flight recorder set_recording, take_transcript_json, replay_json", {
        auto prog = compileModules([["host", HOST_IFACE], ["plugin", PLUGIN_SRC]], "plugin");
        auto linker = Linker.create();
        linker.bind("host.log", (const(ValueRef)[] args) => Value.unit());
        linker.bind("host.lookup", (const(ValueRef)[] args) =>
            Value.integer(args[0].asStr() == "a" ? 10 : 32));
        linker.bind("host.fail", (const(ValueRef)[] args) => Value.integer(0));
        auto inst = linker.instantiate(prog);
        auto vm = Vm.create();

        // Empty before recording.
        bool gotEmpty = false;
        try {
            vm.takeTranscriptJson();
        } catch (MorrowException ex) {
            gotEmpty = (ex.status == Status.notFound);
        }
        check(gotEmpty, "takeTranscriptJson before recording must fail with Status.notFound");

        vm.setRecording(true);
        auto a = Value.stringVal("a");
        auto b = Value.stringVal("b");
        auto outcome = vm.call(inst, "sum", [a.view, b.view]);
        check(outcome.value.view.asInt() == 42, "recorded call must return 42");

        auto transcript = vm.takeTranscriptJson();
        check(transcript.canFind(`"export":"sum"`), "transcript must record export sum");

        // Taking clears the stored transcript.
        bool gotTaken = false;
        try {
            vm.takeTranscriptJson();
        } catch (MorrowException ex) {
            gotTaken = (ex.status == Status.notFound);
        }
        check(gotTaken, "second takeTranscriptJson must fail with Status.notFound");

        // Offline replay matches.
        auto report = prog.replayJson(transcript);
        check(report.canFind(`"ok":true`), "replay report must report ok:true");
        check(report.canFind(`"export":"sum"`), "replay report must include export sum");

        // Invalid transcript JSON fails with Status.invalidArg and thread-local message.
        bool gotBadTranscript = false;
        try {
            prog.replayJson("not json");
        } catch (MorrowException ex) {
            gotBadTranscript = (ex.status == Status.invalidArg) && ex.msg.length > 0;
        }
        check(gotBadTranscript, "invalid transcript must fail with Status.invalidArg");
    });

    writefln("D smoke tests: %d passed, %d failed", passed, failed);
    return failed == 0 ? 0 : 1;
}
