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

    const schema = try config.inputSchemaJson("main");
    defer schema.deinit();
    try testing.expect(contains(schema.bytes(), "8080"));

    const program = try config.program();
    defer program.deinit();
    try testing.expect(program.logicalSize() > 0);
}
