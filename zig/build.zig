//! Build and test the Zig binding against the Rust `libmorrow_ffi.a` static library.
//!
//! Run from this directory after `cargo build -p morrow-ffi`:
//!
//!     mise x zig@0.16.0 -- zig build test
//!
//! Pass `-Dmorrow-lib=<path to libmorrow_ffi.a>` to link a different build. Pass
//! `-Dconfig=true` to also test strict configuration, which needs a library built with
//! `cargo build -p morrow-ffi --features config`.

const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const lib_path = b.option(
        []const u8,
        "morrow-lib",
        "Path to libmorrow_ffi.a (default: ../target/debug/libmorrow_ffi.a)",
    ) orelse "../target/debug/libmorrow_ffi.a";
    const with_config = b.option(
        bool,
        "config",
        "Also test strict configuration (needs a library built with --features config)",
    ) orelse false;

    const morrow = b.addModule("morrow", .{
        .root_source_file = b.path("morrow.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = true,
    });
    morrow.addIncludePath(b.path("../c/include"));
    morrow.addObjectFile(b.path(lib_path));
    if (target.result.os.tag == .linux) {
        // Rust's std unwinds panics through libunwind's `_Unwind_*` symbols.
        morrow.linkSystemLibrary("unwind", .{});
    }

    const test_step = b.step("test", "Run the Morrow Zig binding tests");
    addTests(b, test_step, morrow, "smoke_test.zig", target, optimize);
    if (with_config) addTests(b, test_step, morrow, "config_test.zig", target, optimize);
}

fn addTests(
    b: *std.Build,
    step: *std.Build.Step,
    morrow: *std.Build.Module,
    root: []const u8,
    target: std.Build.ResolvedTarget,
    optimize: std.builtin.OptimizeMode,
) void {
    const tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path(root),
            .target = target,
            .optimize = optimize,
            .imports = &.{.{ .name = "morrow", .module = morrow }},
        }),
    });
    if (target.result.os.tag == .linux) {
        // Zig's self-hosted ELF linker cannot yet read `.sframe` sections in recent glibc
        // startup objects; LLD can.
        tests.use_lld = true;
        tests.use_llvm = true;
    }
    step.dependOn(&b.addRunArtifact(tests).step);
}
