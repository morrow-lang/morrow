const std = @import("std");
const morrow = @import("morrow");

const testing = std.testing;

fn compile(modules: []const [2][]const u8, root: []const u8) !morrow.Program {
    const sources = try morrow.Sources.init();
    defer sources.deinit();
    for (modules) |m| try sources.add(m[0], m[1]);
    switch (try sources.compile(root)) {
        .program => |p| return p,
        .diagnostics => |d| {
            defer d.deinit();
            std.debug.print("compile failed: {s}\n", .{d.json()});
            return error.TestUnexpectedResult;
        },
    }
}

fn expectCanonical(value: morrow.ValueRef, expected: []const u8) !void {
    const buf = try value.formatCanonical();
    defer buf.deinit();
    try testing.expectEqualStrings(expected, buf.bytes());
}

test "abi version" {
    try testing.expectEqual(morrow.abi_version, morrow.version());
}

test "compile errors return diagnostics json" {
    const sources = try morrow.Sources.init();
    defer sources.deinit();
    try sources.add("main", "pub fn main() -> Int {\n    false\n}\n");
    try testing.expectError(error.Utf8, sources.add("bad", "\xff"));
    const result = try sources.compile("main");
    try testing.expect(result == .diagnostics);
    const diags = result.diagnostics;
    defer diags.deinit();
    try testing.expect(diags.count() >= 1);
    try testing.expect(std.mem.indexOf(u8, diags.json(), "\"ok\":false") != null);
    try testing.expect(std.mem.indexOf(u8, diags.json(), "\"line\":2") != null);
}

test "bytecode roundtrip" {
    const program = try compile(&.{.{ "main", "pub fn main() -> Int {\n    6 * 7\n}\n" }}, "main");
    const image = try program.encode();
    defer image.deinit();
    program.deinit();

    try testing.expectError(error.BadBytecode, morrow.Program.load(image.bytes()[0 .. image.bytes().len / 2]));
    const reloaded = try morrow.Program.load(image.bytes());
    defer reloaded.deinit();
    try testing.expect(reloaded.logicalSize() > 0);

    const linker = try morrow.Linker.init();
    defer linker.deinit();
    const instance = try linker.instantiate(reloaded);
    defer instance.deinit();
    const vm = try morrow.Vm.init();
    defer vm.deinit();

    const outcome = try vm.call(instance, "main", &.{}, null);
    defer outcome.deinit();
    try testing.expectEqual(@as(i64, 42), try outcome.ok.value.ref().asInt());
    try testing.expectError(error.NotFound, vm.call(instance, "missing", &.{}, null));
}

const Host = struct {
    lookups: usize = 0,
    dropped: usize = 0,
    vm: ?morrow.Vm = null,
    instance: ?morrow.Instance = null,
    reentrant: ?anyerror = null,

    fn lookup(self: *Host, call: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {
        _ = call;
        self.lookups += 1;
        const key = try args[0].asStr();
        return morrow.Value.int(if (std.mem.eql(u8, key, "a")) 10 else 32);
    }

    fn fail(self: *Host, call: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {
        _ = self;
        call.setError(try args[0].asStr());
        return error.HostFailed;
    }

    fn failNamed(self: *Host, call: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {
        _ = self;
        _ = call;
        _ = args;
        return error.DiskOnFire;
    }

    fn burn(self: *Host, call: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {
        _ = self;
        const amount = try args[0].asInt();
        const ok = if (call.chargeFuel(@intCast(amount))) true else |_| false;
        return morrow.Value.boolean(ok);
    }

    fn reenter(self: *Host, call: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {
        _ = call;
        _ = args;
        if (self.vm.?.call(self.instance.?, "leaf", &.{}, null)) |outcome| {
            outcome.deinit();
        } else |err| {
            self.reentrant = err;
        }
        return morrow.Value.int(7);
    }

    fn drop(self: *Host) void {
        self.dropped += 1;
    }
};

const host_iface =
    \\pub extern fn lookup(key: String) -> Int
    \\pub extern fn fail(msg: String) -> Int
    \\pub extern fn fail_named() -> Int
    \\pub extern fn burn(amount: Int) -> Bool
    \\pub extern fn reenter() -> Int
    \\
;

const host_plugin =
    \\import host
    \\
    \\pub fn sum(a: String, b: String) -> Int {
    \\    host.lookup(a) + host.lookup(b)
    \\}
    \\
    \\pub fn explode(msg: String) -> Int {
    \\    host.fail(msg)
    \\}
    \\
    \\pub fn explode_named() -> Int {
    \\    host.fail_named()
    \\}
    \\
    \\pub fn burn(amount: Int) -> Bool {
    \\    host.burn(amount)
    \\}
    \\
    \\pub fn outer() -> Int {
    \\    host.reenter()
    \\}
    \\
    \\pub fn leaf() -> Int {
    \\    1
    \\}
    \\
;

test "host callbacks, userdata, fuel, errors, re-entrancy" {
    const program = try compile(&.{ .{ "host", host_iface }, .{ "plugin", host_plugin } }, "plugin");
    defer program.deinit();

    var host = Host{};
    const linker = try morrow.Linker.init();
    try testing.expectError(error.Link, linker.instantiate(program));
    try linker.bind("host.lookup", Host, &host, Host.lookup, Host.drop);
    try linker.bind("host.fail", Host, &host, Host.fail, null);
    try linker.bind("host.fail_named", Host, &host, Host.failNamed, null);
    try linker.bind("host.burn", Host, &host, Host.burn, null);
    try linker.bind("host.reenter", Host, &host, Host.reenter, null);
    try testing.expectError(error.Link, linker.bind("host.burn", Host, &host, Host.burn, null));
    const instance = try linker.instantiate(program);
    const vm = try morrow.Vm.init();
    defer vm.deinit();
    host.vm = vm;
    host.instance = instance;

    {
        const a = try morrow.Value.string("a");
        defer a.deinit();
        const b = try morrow.Value.string("b");
        defer b.deinit();
        const outcome = try vm.call(instance, "sum", &.{ a.ref(), b.ref() }, morrow.default_limits);
        defer outcome.deinit();
        try expectCanonical(outcome.ok.value.ref(), "42");
        try testing.expectEqual(@as(usize, 2), host.lookups);
    }

    {
        const msg = try morrow.Value.string("disk on fire");
        defer msg.deinit();
        const outcome = try vm.call(instance, "explode", &.{msg.ref()}, null);
        defer outcome.deinit();
        try testing.expectEqual(morrow.Trap.Kind.host_error, outcome.trap.kind());
        try testing.expectEqualStrings("disk on fire", outcome.trap.message());
        try testing.expect(std.mem.indexOf(u8, outcome.trap.json(), "\"trap\":\"HostError\"") != null);
    }

    {
        const outcome = try vm.call(instance, "explode_named", &.{}, null);
        defer outcome.deinit();
        try testing.expectEqualStrings("DiskOnFire", outcome.trap.message());
    }

    {
        const zero = try morrow.Value.int(0);
        defer zero.deinit();
        const some = try morrow.Value.int(25);
        defer some.deinit();
        const base = try vm.call(instance, "burn", &.{zero.ref()}, morrow.default_limits);
        defer base.deinit();
        const charged = try vm.call(instance, "burn", &.{some.ref()}, morrow.default_limits);
        defer charged.deinit();
        try expectCanonical(charged.ok.value.ref(), "true");
        try testing.expectEqual(base.ok.stats.fuel_used + 25, charged.ok.stats.fuel_used);

        const huge = try morrow.Value.int(1_000_000);
        defer huge.deinit();
        const trapped = try vm.call(instance, "burn", &.{huge.ref()}, morrow.default_limits);
        defer trapped.deinit();
        try testing.expectEqual(morrow.Trap.Kind.out_of_fuel, trapped.trap.kind());
    }

    {
        const outcome = try vm.call(instance, "outer", &.{}, null);
        defer outcome.deinit();
        try expectCanonical(outcome.ok.value.ref(), "7");
        try testing.expectEqual(@as(?anyerror, error.Reentrant), host.reentrant);
    }

    linker.deinit();
    try testing.expectEqual(@as(usize, 0), host.dropped);
    instance.deinit();
    try testing.expectEqual(@as(usize, 1), host.dropped);
}

test "out of fuel and out of memory traps" {
    const src =
        \\pub fn spin(n: Int) -> Int {
        \\    let mut i = 0
        \\    while i < n {
        \\        i += 1
        \\    }
        \\    i
        \\}
        \\
        \\pub fn grow(n: Int) -> List<Int> {
        \\    let mut xs: List<Int> = []
        \\    for i in 0..n {
        \\        xs.push(i)
        \\    }
        \\    xs
        \\}
        \\
    ;
    const program = try compile(&.{.{ "main", src }}, "main");
    defer program.deinit();
    const linker = try morrow.Linker.init();
    defer linker.deinit();
    const instance = try linker.instantiate(program);
    defer instance.deinit();
    const vm = try morrow.Vm.init();
    defer vm.deinit();
    const n = try morrow.Value.int(300);
    defer n.deinit();

    const ok = try vm.call(instance, "spin", &.{n.ref()}, morrow.default_limits);
    const fuel = ok.ok.stats.fuel_used;
    ok.deinit();
    var limits = morrow.default_limits;
    limits.fuel = fuel - 1;
    const fuel_trap = try vm.call(instance, "spin", &.{n.ref()}, limits);
    defer fuel_trap.deinit();
    try testing.expectEqual(morrow.Trap.Kind.out_of_fuel, fuel_trap.trap.kind());
    try testing.expectEqual(fuel - 1, fuel_trap.trap.stats().fuel_used);
    try testing.expect(std.mem.indexOf(u8, fuel_trap.trap.json(), "\"trap\":\"OutOfFuel\"") != null);

    const grown = try vm.call(instance, "grow", &.{n.ref()}, morrow.default_limits);
    try testing.expectEqual(@as(usize, 300), grown.ok.value.ref().len());
    const mem = grown.ok.stats.mem_peak;
    grown.deinit();
    limits = morrow.default_limits;
    limits.memory_bytes = mem - 1;
    const mem_trap = try vm.call(instance, "grow", &.{n.ref()}, limits);
    defer mem_trap.deinit();
    try testing.expectEqual(morrow.Trap.Kind.out_of_memory, mem_trap.trap.kind());
}

test "value roundtrip" {
    const src =
        \\pub record Point {
        \\    x: Int,
        \\    y: Float,
        \\}
        \\
        \\pub enum Shape {
        \\    Circle(Float),
        \\    Dot,
        \\}
        \\
        \\pub record All {
        \\    unit: Unit,
        \\    flag: Bool,
        \\    count: Int,
        \\    ratio: Float,
        \\    name: String,
        \\    tags: List<String>,
        \\    ids: Map<Int, String>,
        \\    origin: Point,
        \\    shape: Shape,
        \\    maybe: Option<Int>,
        \\}
        \\
        \\pub fn echo(a: All) -> All {
        \\    a
        \\}
        \\
    ;
    const expected = "All((), false, 9, 2.5, \"zig\", [\"a\"], [1: \"one\", 7: \"seven\"], Point(1, 0.5), Shape::Dot, None)";
    const program = try compile(&.{.{ "main", src }}, "main");
    defer program.deinit();
    const linker = try morrow.Linker.init();
    defer linker.deinit();
    const instance = try linker.instantiate(program);
    defer instance.deinit();
    const vm = try morrow.Vm.init();
    defer vm.deinit();

    try testing.expectError(error.NonFinite, morrow.Value.float(std.math.inf(f64)));

    const tags = try morrow.Value.list();
    try tags.push(try morrow.Value.string("a"));
    const ids = try morrow.Value.map();
    try ids.insertInt(7, try morrow.Value.string("seven"));
    try ids.insertInt(1, try morrow.Value.string("one"));
    try testing.expectError(error.Type, ids.insertStr("x", try morrow.Value.unit()));

    const all = try morrow.Value.record("All", &.{
        try morrow.Value.unit(),
        try morrow.Value.boolean(false),
        try morrow.Value.int(9),
        try morrow.Value.float(2.5),
        try morrow.Value.string("zig"),
        tags,
        ids,
        try morrow.Value.record("Point", &.{ try morrow.Value.int(1), try morrow.Value.float(0.5) }),
        try morrow.Value.variant("Shape", "Dot", &.{}),
        try morrow.Value.variant("Option", "None", &.{}),
    });
    defer all.deinit();
    try expectCanonical(all.ref(), expected);

    const outcome = try vm.call(instance, "echo", &.{all.ref()}, null);
    defer outcome.deinit();
    const r = outcome.ok.value.ref();
    try expectCanonical(r, expected);
    try testing.expectEqual(morrow.ValueKind.record, r.kind());
    try testing.expectEqualStrings("All", try r.typeName());
    try testing.expectEqual(@as(usize, 10), r.len());
    try testing.expectEqual(morrow.ValueKind.unit, r.field(0).?.kind());
    try testing.expectEqual(false, try r.field(1).?.asBool());
    try testing.expectEqual(@as(i64, 9), try r.field(2).?.asInt());
    try testing.expectEqual(@as(f64, 2.5), try r.field(3).?.asFloat());
    try testing.expectEqualStrings("zig", try r.field(4).?.asStr());
    try testing.expectEqualStrings("a", try r.field(5).?.listGet(0).?.asStr());
    try testing.expect(r.field(5).?.listGet(1) == null);
    const entry = try r.field(6).?.mapEntry(1);
    try testing.expectEqual(@as(i64, 7), entry.key.int);
    try testing.expectEqualStrings("seven", try entry.value.asStr());
    try testing.expectError(error.NotFound, r.field(6).?.mapEntry(2));
    try testing.expectEqualStrings("Dot", try r.field(8).?.variantName());
    try testing.expectEqualStrings("None", try r.field(9).?.variantName());
    try testing.expectError(error.Type, r.field(2).?.asStr());
    try testing.expect(r.field(10) == null);
}

const deferred_iface =
    \\pub extern fn lookup(key: String) -> Int
    \\pub extern fn log(msg: String) -> Unit
    \\
;

const deferred_plugin =
    \\import host
    \\
    \\pub fn sum(a: String, b: String) -> Int {
    \\    host.log(a)
    \\    host.lookup(a) + host.lookup(b)
    \\}
    \\
    \\pub fn spin(n: Int) -> Int {
    \\    let mut i = 0
    \\    while i < n {
    \\        i += 1
    \\    }
    \\    i
    \\}
    \\
;

test "schema and reachability manifests" {
    const program = try compile(&.{ .{ "host", deferred_iface }, .{ "plugin", deferred_plugin } }, "plugin");
    defer program.deinit();

    const reaches = try program.reachesJson("sum");
    defer reaches.deinit();
    try testing.expectEqualStrings("[\"host.log\",\"host.lookup\"]", reaches.bytes());
    const none = try program.reachesJson("spin");
    defer none.deinit();
    try testing.expectEqualStrings("[]", none.bytes());
    try testing.expectError(error.NotFound, program.reachesJson("missing"));

    const schema = try program.schemaJson();
    defer schema.deinit();
    const json = schema.bytes();
    try testing.expect(std.mem.startsWith(u8, json, "{\"consts\":[],\"exports\":[{\"may_call\":[],\"name\":\"spin\""));
    try testing.expect(std.mem.indexOf(u8, json, "\"schema_version\":1") != null);
    try testing.expect(std.mem.indexOf(u8, json, "{\"name\":\"host.lookup\",\"params\":[\"String\"],\"returns\":\"Int\"}") != null);
}

test "fuel-sliced runs match blocking calls" {
    const program = try compile(&.{ .{ "host", deferred_iface }, .{ "plugin", deferred_plugin } }, "plugin");
    defer program.deinit();
    const linker = try morrow.Linker.init();
    defer linker.deinit();
    try linker.deferExtern("host.lookup");
    try linker.deferExtern("host.log");
    const instance = try linker.instantiate(program);
    defer instance.deinit();
    const vm = try morrow.Vm.init();
    defer vm.deinit();

    const n = try morrow.Value.int(250);
    defer n.deinit();
    const blocking = try vm.call(instance, "spin", &.{n.ref()}, morrow.default_limits);
    defer blocking.deinit();

    try testing.expect(try vm.start(instance, "spin", &.{n.ref()}, morrow.default_limits) == .started);
    try testing.expectError(error.Reentrant, vm.start(instance, "spin", &.{n.ref()}, null));
    var slices: usize = 0;
    const done = while (true) {
        slices += 1;
        const step = try vm.step(40);
        switch (step) {
            .yielded => continue,
            .done => |d| break d,
            else => return error.TestUnexpectedResult,
        }
    };
    defer done.value.deinit();
    try testing.expect(slices > 5);
    try testing.expectEqual(@as(i64, 250), try done.value.ref().asInt());
    try testing.expectEqual(blocking.ok.stats.fuel_used, done.stats.fuel_used);
    try testing.expectEqual(blocking.ok.stats.mem_peak, done.stats.mem_peak);

    // Cancel mid-run; the VM is idle and reusable afterwards.
    _ = try vm.start(instance, "spin", &.{n.ref()}, null);
    try testing.expect(try vm.step(5) == .yielded);
    vm.cancel();
    try testing.expectError(error.InvalidArg, vm.step(5));
}

test "deferred host calls without callbacks" {
    const program = try compile(&.{ .{ "host", deferred_iface }, .{ "plugin", deferred_plugin } }, "plugin");
    defer program.deinit();
    const linker = try morrow.Linker.init();
    defer linker.deinit();
    try linker.deferExtern("host.lookup");
    try linker.deferExtern("host.log");
    try testing.expectError(error.Link, linker.deferExtern("host.log"));
    const instance = try linker.instantiate(program);
    const vm = try morrow.Vm.init();
    defer vm.deinit();

    const a = try morrow.Value.string("a");
    defer a.deinit();
    const b = try morrow.Value.string("b");
    defer b.deinit();

    try testing.expect(try vm.start(instance, "sum", &.{ a.ref(), b.ref() }, null) == .started);
    // The run keeps the instance alive.
    instance.deinit();

    var logged: usize = 0;
    var looked_up: usize = 0;
    const done = while (true) {
        const step = try vm.step(1000);
        switch (step) {
            .yielded => {},
            .host_call => {
                const pending = try vm.pendingCall();
                try testing.expectEqual(@as(usize, 1), pending.args.len);
                const key = try pending.args[0].asStr();
                if (std.mem.eql(u8, pending.name, "host.log")) {
                    logged += 1;
                    try vm.provide(try morrow.Value.unit(), 0);
                } else {
                    try testing.expectEqualStrings("host.lookup", pending.name);
                    looked_up += 1;
                    try vm.provide(try morrow.Value.int(if (std.mem.eql(u8, key, "a")) 10 else 32), 0);
                }
            },
            .done => |d| break d,
            .trap => |t| {
                t.deinit();
                return error.TestUnexpectedResult;
            },
        }
    };
    defer done.value.deinit();
    try testing.expectEqual(@as(usize, 1), logged);
    try testing.expectEqual(@as(usize, 2), looked_up);
    try testing.expectEqual(@as(i64, 42), try done.value.ref().asInt());

    // A host-side failure ends the run; the next step reports the trap.
    const again = try linker.instantiate(program);
    defer again.deinit();
    _ = try vm.start(again, "sum", &.{ a.ref(), b.ref() }, null);
    try testing.expect(try vm.step(std.math.maxInt(u64)) == .host_call);
    try testing.expectError(error.InvalidArg, vm.step(1));
    try testing.expectError(error.Trap, vm.provideError("log is full"));
    const failed = try vm.step(1);
    defer failed.deinit();
    try testing.expect(failed == .trap);
    try testing.expectEqual(morrow.Trap.Kind.host_error, failed.trap.kind());
    try testing.expectEqualStrings("log is full", failed.trap.message());

    // A reply of the wrong type traps with HostTypeMismatch.
    _ = try vm.start(again, "sum", &.{ a.ref(), b.ref() }, null);
    try testing.expect(try vm.step(std.math.maxInt(u64)) == .host_call);
    try testing.expectError(error.Trap, vm.provide(try morrow.Value.boolean(true), 0));
    const mismatch = try vm.step(1);
    defer mismatch.deinit();
    try testing.expectEqual(morrow.Trap.Kind.host_type_mismatch, mismatch.trap.kind());

    // Cancel drops a pending call.
    _ = try vm.start(again, "sum", &.{ a.ref(), b.ref() }, null);
    try testing.expect(try vm.step(std.math.maxInt(u64)) == .host_call);
    vm.cancel();
    try testing.expectError(error.InvalidArg, vm.pendingCall());
}

test "record and replay transcript" {
    const program = try compile(&.{ .{ "host", deferred_iface }, .{ "plugin", deferred_plugin } }, "plugin");
    defer program.deinit();

    const linker = try morrow.Linker.init();
    defer linker.deinit();
    try linker.deferExtern("host.log");
    try linker.deferExtern("host.lookup");
    const instance = try linker.instantiate(program);
    defer instance.deinit();

    const vm = try morrow.Vm.init();
    defer vm.deinit();
    try testing.expectError(error.NotFound, vm.takeTranscriptJson());
    try vm.setRecording(true);

    const a = try morrow.Value.string("a");
    defer a.deinit();
    const b = try morrow.Value.string("b");
    defer b.deinit();
    _ = try vm.start(instance, "sum", &.{ a.ref(), b.ref() }, null);
    const done = while (true) {
        const step = try vm.step(std.math.maxInt(u64));
        switch (step) {
            .yielded => {},
            .host_call => {
                const pending = try vm.pendingCall();
                if (std.mem.eql(u8, pending.name, "host.log")) {
                    try vm.provide(try morrow.Value.unit(), 0);
                } else {
                    const key = try pending.args[0].asStr();
                    try vm.provide(try morrow.Value.int(if (std.mem.eql(u8, key, "a")) 10 else 32), 0);
                }
            },
            .done => |d| break d,
            else => return error.TestUnexpectedResult,
        }
    };
    defer done.value.deinit();
    try testing.expectEqual(@as(i64, 42), try done.value.ref().asInt());

    const transcript = try vm.takeTranscriptJson();
    defer transcript.deinit();
    try testing.expect(std.mem.indexOf(u8, transcript.bytes(), "\"export\":\"sum\"") != null);
    try testing.expectError(error.NotFound, vm.takeTranscriptJson());

    const report = try program.replayJson(transcript.bytes());
    defer report.deinit();
    try testing.expect(std.mem.indexOf(u8, report.bytes(), "\"ok\":true") != null);
}
