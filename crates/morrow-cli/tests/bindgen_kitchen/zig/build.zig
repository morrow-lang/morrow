//! Builds and runs the kitchen-sink tests over generated Zig bindings.
//!
//!     zig build test -Drepo=<morrow checkout> -Dmorrow-lib=<path to libmorrow_ffi.a>
//!
//! `-Dbindings=<file>` and `-Dharness=<file>` swap in another generated file and test root,
//! for example to type-check the `--mode blocking` output with `refAllDecls`.

const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const repo = b.option([]const u8, "repo", "Morrow checkout") orelse "../../../..";
    const lib = b.option([]const u8, "morrow-lib", "Path to libmorrow_ffi.a") orelse
        b.fmt("{s}/target/debug/libmorrow_ffi.a", .{repo});
    const bindings = b.option([]const u8, "bindings", "Generated bindings") orelse "kitchen.zig";
    const harness = b.option([]const u8, "harness", "Test root") orelse "kitchen_test.zig";

    const morrow = b.addModule("morrow", .{
        .root_source_file = .{ .cwd_relative = b.fmt("{s}/zig/morrow.zig", .{repo}) },
        .target = target,
        .optimize = optimize,
        .link_libc = true,
    });
    morrow.addIncludePath(.{ .cwd_relative = b.fmt("{s}/c/include", .{repo}) });
    morrow.addObjectFile(.{ .cwd_relative = lib });
    if (target.result.os.tag == .linux) morrow.linkSystemLibrary("unwind", .{});

    const kitchen = b.addModule("kitchen", .{
        .root_source_file = b.path(bindings),
        .target = target,
        .optimize = optimize,
        .imports = &.{.{ .name = "morrow", .module = morrow }},
    });
    const tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path(harness),
            .target = target,
            .optimize = optimize,
            .imports = &.{
                .{ .name = "morrow", .module = morrow },
                .{ .name = "kitchen", .module = kitchen },
            },
        }),
    });
    if (target.result.os.tag == .linux) {
        // Zig's self-hosted ELF linker cannot yet read `.sframe` sections; LLD can.
        tests.use_lld = true;
        tests.use_llvm = true;
    }
    b.step("test", "Run the kitchen-sink tests").dependOn(&b.addRunArtifact(tests).step);
}
