const std = @import("std");
const morrow = @import("morrow");
const k = @import("kitchen");

const testing = std.testing;

fn load(plugin: []const u8) !morrow.Program {
    const sources = try morrow.Sources.init();
    defer sources.deinit();
    try sources.add("kitchen", @embedFile("kitchen.mr"));
    try sources.add("plugin", plugin);
    switch (try sources.compile("plugin")) {
        .program => |p| return p,
        .diagnostics => |d| {
            defer d.deinit();
            std.debug.print("compile failed: {s}\n", .{d.json()});
            return error.TestUnexpectedResult;
        },
    }
}

fn item(class: []const u8) k.Item {
    return .{
        .class = class,
        .func = 3,
        .default = true,
        .def = 2.5,
        .@"var" = &.{"a"},
        .this = &.{.{ .key = "x", .value = 1 }},
        .interface = @as(?i64, null),
        .package = null,
        .from = &.{.{ .key = 2, .value = 0.5 }},
        .@"switch" = {},
        .none = -1,
        .@"error" = "e",
        .chan = false,
        .with = std.math.minInt(i64),
    };
}

const Host = struct {
    logs: usize = 0,

    pub fn lookup(_: *Host, _: std.mem.Allocator, key: []const u8, limit: i64) !k.MorrowResult(k.Item, []const u8) {
        _ = limit;
        if (std.mem.eql(u8, key, "missing")) return .{ .err = "no such key" };
        return .{ .ok = item("k") };
    }
    pub fn log(self: *Host, _: std.mem.Allocator, message: []const u8) !void {
        try testing.expectEqualStrings("run", message);
        self.logs += 1;
    }
    pub fn nested(_: *Host, _: std.mem.Allocator, value: ??i64) !?void {
        if (value) |inner| if (inner == null) return {};
        return null;
    }
    pub fn scores(_: *Host, arena: std.mem.Allocator) ![]const k.MapEntry([]const u8, i64) {
        const out = try arena.alloc(k.MapEntry([]const u8, i64), 2);
        out[0] = .{ .key = "b", .value = 2 };
        out[1] = .{ .key = "a", .value = 1 };
        return out;
    }
    pub fn paint(_: *Host, _: std.mem.Allocator, color: k.Color, shape: k.Shape) ![]const k.Color {
        if (shape == .rect) return error.NoRectangles;
        return if (color == .green) &.{ .green, .red } else error.WrongColor;
    }
};

test "blocking" {
    const program = try load(@embedFile("plugin.mr"));
    defer program.deinit();
    var host = Host{};
    const instance = try k.instantiate(testing.allocator, program, Host, &host);
    defer instance.deinit();
    const vm = try morrow.Vm.init();
    defer vm.deinit();

    const outcome = try k.run(testing.allocator, vm, instance, null, item("k"), .{ .tagged = .{ item("k"), &.{"t"} } });
    defer outcome.deinit();
    const result = outcome.ok.value;
    const report = result.ok;
    try testing.expectEqual(k.Color.blue, report.color);
    try testing.expectEqual(std.math.maxInt(i64), report.big);
    try testing.expect(report.maybe != null and report.maybe.? == null);
    try testing.expect(report.unit_opt != null);
    try testing.expectEqualStrings("k", report.outcome.ok.class);
    try testing.expectEqual(std.math.minInt(i64), report.shape.tagged[0].with);
    try testing.expectEqualStrings("t", report.shape.tagged[1][0]);
    try testing.expectEqual(@as(usize, 2), report.nested[0].len);
    try testing.expectEqualStrings("a", report.nested[0][0].key);
    try testing.expectEqual(@as(?i64, 1), report.nested[0][0].value);
    try testing.expectEqual(@as(?i64, null), report.nested[0][1].value);
    try testing.expectEqual(@as(usize, 1), host.logs);

    const cases = [_]??i64{ null, @as(?i64, null), @as(?i64, 7) };
    for (cases) |case| {
        const echoed = try k.echo(testing.allocator, vm, instance, null, case, .green);
        defer echoed.deinit();
        try testing.expectEqual(case, echoed.ok.value);
    }
    const big = try k.biggest(testing.allocator, vm, instance, null);
    defer big.deinit();
    try testing.expectEqual(std.math.minInt(i64), big.ok.value);
    const touched = try k.touch(testing.allocator, vm, instance, null, {}, {});
    defer touched.deinit();
    try testing.expect(touched == .ok);

    const missing = try k.run(testing.allocator, vm, instance, null, item("missing"), .empty);
    defer missing.deinit();
    try testing.expectEqualStrings("no such key", missing.ok.value.ok.outcome.err);

    // A host error becomes a HostError trap.
    const trapped = try k.run(testing.allocator, vm, instance, null, item("k"), .{ .rect = .{ 1.0, 2.0 } });
    defer trapped.deinit();
    try testing.expectEqual(morrow.Trap.Kind.host_error, trapped.trap.kind());
    try testing.expect(std.mem.indexOf(u8, trapped.trap.message(), "NoRectangles") != null);
}

test "stepped" {
    const program = try load(@embedFile("plugin.mr"));
    defer program.deinit();
    const instance = try k.instantiateDeferred(program);
    defer instance.deinit();
    const vm = try morrow.Vm.init();
    defer vm.deinit();
    var arena = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();

    try testing.expect(try k.startRun(vm, instance, null, item("s"), .{ .circle = 1.5 }) == .started);
    var calls: usize = 0;
    while (true) {
        const step = try vm.step(1_000);
        switch (step) {
            .yielded => continue,
            .trap => |trap| {
                defer trap.deinit();
                std.debug.print("trap: {s}\n", .{trap.message()});
                return error.TestUnexpectedResult;
            },
            .done => |done| {
                defer done.value.deinit();
                const result = try k.decodeRunReturn(a, done.value.ref());
                try testing.expectEqualStrings("s", result.ok.outcome.ok.class);
                break;
            },
            .host_call => {
                calls += 1;
                switch (try k.decodePendingCall(a, vm)) {
                    .lookup => |call| try k.provideLookup(vm, .{ .ok = item(call.key) }, 0),
                    .log => try k.provideLog(vm, 0),
                    .nested => try k.provideNested(vm, null, 0),
                    .scores => try k.provideScores(vm, &.{}, 0),
                    .paint => |call| try k.providePaint(vm, &.{call.color}, 0),
                }
            },
        }
    }
    try testing.expectEqual(@as(usize, 5), calls);
}

test "verify rejects a mismatched plugin" {
    const program = try load("import kitchen\npub const VERSION: Int = 1\npub fn run(input: kitchen.Item, shape: kitchen.Shape) -> Int { 1 }\n");
    defer program.deinit();
    try testing.expectError(error.Link, k.verify(program));
    try testing.expect(std.mem.indexOf(u8, morrow.lastError(), "run") != null);
}

test "contract constants" {
    try testing.expectEqual(@as(usize, 64), k.CONTRACT_SHA256.len);
    try testing.expect(std.mem.startsWith(u8, k.CONTRACT_JSON, "{\"consts\""));
}
