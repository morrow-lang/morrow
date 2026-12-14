//! Strict configuration tests. Run with `zig build test -Dconfig=true` against a library
//! built with `cargo build -p morrow-ffi --features config`.

const std = @import("std");
const morrow = @import("morrow");

const testing = std.testing;

const source =
    \\type Port = Int where 0 < self && self < 65536
    \\pub record Web {
    \\    port: Port = 8080,
    \\    host: String = "localhost",
    \\}
    \\pub pure fn main(web: Web) -> Web { web }
    \\pub pure fn spin(n: Int) -> Int {
    \\    let mut i = 0
    \\    while i < n {
    \\        i += 1
    \\    }
    \\    i
    \\}
    \\pub extern fn host_read() -> Int
    \\pub fn impure() -> Int { host_read() }
    \\
;

fn compileConfig() !morrow.Config {
    const sources = try morrow.Sources.init();
    defer sources.deinit();
    try sources.add("app", source);
    switch (try morrow.Config.compile(sources, "app")) {
        .config => |config| return config,
        .diagnostics => |d| {
            defer d.deinit();
            std.debug.print("compile failed: {s}\n", .{d.json()});
            return error.TestUnexpectedResult;
        },
    }
}

fn contains(haystack: []const u8, needle: []const u8) bool {
    return std.mem.indexOf(u8, haystack, needle) != null;
}

test "layers merge over source defaults" {
    const config = try compileConfig();
    defer config.deinit();
    const layers = [_]morrow.ConfigLayer{
        morrow.configLayer("base", "{\"web\":{\"port\":443}}"),
        morrow.configLayer("local", "{\"web\":{\"host\":\"example.org\"}}"),
    };
    const outcome = try config.evaluate("main", &layers, .{ .format = .toml });
    defer outcome.deinit();
    try testing.expect(outcome == .ok);
    try testing.expect(contains(outcome.ok.text.bytes(), "port = 443"));
    try testing.expectEqual(morrow.ValueKind.record, outcome.ok.value.ref().kind());
}

test "rejections, traps and missing exports" {
    const config = try compileConfig();
    defer config.deinit();
    const layers = [_]morrow.ConfigLayer{
        morrow.configLayer("base", "{\"web\":{\"port\":443}}"),
        morrow.configLayer("local", "{\"web\":{\"port\":444}}"),
    };
    const rejected = try config.evaluate("main", &layers, .{ .deny_conflicts = true });
    defer rejected.deinit();
    try testing.expect(rejected == .rejected);
    try testing.expect(contains(rejected.rejected.bytes(), "\"previous_layer\":\"base\""));

    const spin = [_]morrow.ConfigLayer{morrow.configLayer("x", "{\"n\":1000}")};
    const limits = morrow.Limits{ .fuel = 50, .memory_bytes = 1 << 20, .call_depth = 64 };
    const trapped = try config.evaluate("spin", &spin, .{ .limits = limits });
    defer trapped.deinit();
    try testing.expect(trapped == .trap);
    try testing.expectEqual(morrow.Trap.Kind.out_of_fuel, trapped.trap.kind());

    try testing.expectError(error.NotFound, config.evaluate("missing", &.{}, .{}));
}

test "explain, schema and program" {
    const config = try compileConfig();
    defer config.deinit();
    const layers = [_]morrow.ConfigLayer{morrow.configLayer("local", "{\"web\":{\"port\":444}}")};
    const effect = try config.layerEffectJson("main", &layers, "local", .{});
    defer effect.deinit();
    try testing.expect(effect == .ok);
    try testing.expect(contains(effect.ok.bytes(), "morrow-config-layer-effect"));
    const report = try config.explainJson("main", &layers, "web.port", false);
    defer report.deinit();
    try testing.expect(report == .ok);
    try testing.expect(contains(report.ok.bytes(), "\"source\":\"local\",\"value\":444"));

    const output = try config.outputSchemaJson("main");
    defer output.deinit();
    try testing.expect(contains(output.bytes(), "draft/2020-12"));
    const schema = try config.inputSchemaJson("main");
    defer schema.deinit();
    try testing.expect(contains(schema.bytes(), "8080"));

    const program = try config.program();
    defer program.deinit();
    try testing.expect(program.logicalSize() > 0);
}

test "session caches pure layers with exact limits, purity, stats and clear" {
    const config = try compileConfig();
    const session = try config.session(.{ .capacity = 8 });
    defer session.deinit();
    // Session stays valid after config is freed.
    config.deinit();

    const layers = [_]morrow.ConfigLayer{
        morrow.configLayer("base", "{\"web\":{\"port\":443}}"),
        morrow.configLayer("local", "{\"web\":{\"host\":\"example.org\"}}"),
    };
    const base_limits = morrow.Limits{ .fuel = 100_000, .memory_bytes = 1 << 20, .call_depth = 64 };

    const first = try session.evaluate("main", &layers, .{ .limits = base_limits });
    defer first.deinit();
    try testing.expect(first == .ok);
    try testing.expect(!first.ok.cache_hit);
    try testing.expect(first.ok.stats.fuel_used > 0);

    const second = try session.evaluate("main", &layers, .{ .limits = base_limits, .format = .yaml });
    defer second.deinit();
    try testing.expect(second == .ok);
    try testing.expect(second.ok.cache_hit);
    try testing.expectEqual(first.ok.stats.fuel_used, second.ok.stats.fuel_used);
    try testing.expectEqual(first.ok.stats.mem_peak, second.ok.stats.mem_peak);
    try testing.expect(contains(second.ok.text.bytes(), "port: 443"));

    // Changing any limit field misses the cache.
    const varied = [_]morrow.Limits{
        .{ .fuel = base_limits.fuel + 1, .memory_bytes = base_limits.memory_bytes, .call_depth = base_limits.call_depth },
        .{ .fuel = base_limits.fuel, .memory_bytes = base_limits.memory_bytes / 2, .call_depth = base_limits.call_depth },
        .{ .fuel = base_limits.fuel, .memory_bytes = base_limits.memory_bytes, .call_depth = 32 },
    };
    for (varied) |lim| {
        const miss = try session.evaluate("main", &layers, .{ .limits = lim });
        defer miss.deinit();
        try testing.expect(miss == .ok and !miss.ok.cache_hit);
        const hit = try session.evaluate("main", &layers, .{ .limits = lim });
        defer hit.deinit();
        try testing.expect(hit == .ok and hit.ok.cache_hit);
        try testing.expectEqual(first.ok.stats.fuel_used, hit.ok.stats.fuel_used);
    }

    // Impure exports are refused and counted.
    const impure = try session.evaluate("impure", &.{}, .{});
    defer impure.deinit();
    try testing.expect(impure == .rejected);
    try testing.expect(contains(impure.rejected.bytes(), "\"kind\":\"impure_export\""));

    // Traps are never cached and cannot be bypassed by a looser cached result.
    const spin = [_]morrow.ConfigLayer{morrow.configLayer("x", "{\"n\":500}")};
    const spin_ok = try session.evaluate("spin", &spin, .{ .limits = base_limits });
    defer spin_ok.deinit();
    try testing.expect(spin_ok == .ok and !spin_ok.ok.cache_hit);

    const tight = morrow.Limits{
        .fuel = spin_ok.ok.stats.fuel_used / 2,
        .memory_bytes = base_limits.memory_bytes,
        .call_depth = 64,
    };
    const trapped = try session.evaluate("spin", &spin, .{ .limits = tight });
    defer trapped.deinit();
    try testing.expect(trapped == .trap);
    try testing.expectEqual(morrow.Trap.Kind.out_of_fuel, trapped.trap.kind());

    const st = try session.stats();
    try testing.expectEqual(@as(u64, 4), st.hits);
    try testing.expectEqual(@as(u64, 6), st.misses);
    try testing.expectEqual(@as(u64, 1), st.refused);
    try testing.expectEqual(@as(u64, 5), st.cached_results);
    try testing.expect(st.retained_bytes > 0);

    // Clear resets cached occupancy while preserving cumulative counters.
    session.clear();
    const cleared = try session.stats();
    try testing.expectEqual(@as(u64, 0), cleared.cached_results);
    try testing.expectEqual(@as(u64, 0), cleared.retained_bytes);
    try testing.expectEqual(@as(u64, 4), cleared.hits);

    const after = try session.evaluate("main", &layers, .{ .limits = base_limits });
    defer after.deinit();
    try testing.expect(after == .ok and !after.ok.cache_hit);
    try testing.expectEqual(first.ok.stats.fuel_used, after.ok.stats.fuel_used);
}

test "session bounds bytes and supports typed program calls" {
    const sources = try morrow.Sources.init();
    defer sources.deinit();
    try sources.add("app",
        \\pub pure fn echo(x: String) -> String { x }
        \\pub pure fn nested(x: Option<Option<String>>) -> Bool { x.is_some() }
    );
    const config = switch (try morrow.Config.compile(sources, "app")) {
        .config => |c| c,
        .diagnostics => |d| {
            d.deinit();
            return error.TestUnexpectedResult;
        },
    };
    defer config.deinit();

    const budgeted = try config.session(.{ .capacity = 64, .max_bytes = 400 });
    defer budgeted.deinit();
    const cases = [_]struct { json: []const u8, hit: bool }{
        .{ .json = "{\"x\":\"abc\"}", .hit = false },
        .{ .json = "{\"x\":\"def\"}", .hit = false },
        .{ .json = "{\"x\":\"a very large input\"}", .hit = false },
        .{ .json = "{\"x\":\"def\"}", .hit = true },
    };
    for (cases) |tc| {
        const layers = [_]morrow.ConfigLayer{morrow.configLayer("l", tc.json)};
        const out = try budgeted.evaluate("echo", &layers, .{});
        defer out.deinit();
        try testing.expect(out == .ok and out.ok.cache_hit == tc.hit);
        const st = try budgeted.stats();
        try testing.expect(st.retained_bytes <= 400);
    }
    const bst = try budgeted.stats();
    try testing.expectEqual(@as(u64, 1), bst.evictions);
    try testing.expectEqual(@as(u64, 1), bst.oversized);

    const program = try config.program();
    const psess = try morrow.ConfigSession.initProgram(program, .{ .capacity = 4 });
    defer psess.deinit();
    program.deinit();

    try testing.expectError(error.InvalidArg, psess.evaluate("echo", &.{}, .{}));

    const none_val = try morrow.Value.variant("Option", "None", &.{});
    defer none_val.deinit();
    const inner_none = try morrow.Value.variant("Option", "None", &.{});
    const some_none = try morrow.Value.variant("Option", "Some", &.{inner_none});
    defer some_none.deinit();

    const typed_cases = [_]struct { arg: morrow.ValueRef, expected: bool }{
        .{ .arg = none_val.ref(), .expected = false },
        .{ .arg = some_none.ref(), .expected = true },
    };
    for (typed_cases) |tc| {
        const args = [_]morrow.ValueRef{tc.arg};
        const miss = try psess.call("nested", &args, .{});
        defer miss.deinit();
        try testing.expect(miss == .ok and !miss.ok.cache_hit);
        try testing.expectEqual(tc.expected, try miss.ok.value.ref().asBool());

        const hit = try psess.call("nested", &args, .{});
        defer hit.deinit();
        try testing.expect(hit == .ok and hit.ok.cache_hit);
        try testing.expectEqual(miss.ok.stats.fuel_used, hit.ok.stats.fuel_used);
    }
}
