//! Build and test the Zig binding against the Rust `libmorrow_ffi.a` static library.
//!
//! Run from this directory after `cargo build -p morrow-ffi`:
//!
//!     mise x zig@0.16.0 -- zig build test
//!
//! Pass `-Dmorrow-lib=<path to libmorrow_ffi.a>` to link a different build.

const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const lib_path = b.option(
        []const u8,
        "morrow-lib",
        "Path to libmorrow_ffi.a (default: ../target/debug/libmorrow_ffi.a)",
    ) orelse "../target/debug/libmorrow_ffi.a";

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

    const tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path("smoke_test.zig"),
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

    const run_tests = b.addRunArtifact(tests);
    const test_step = b.step("test", "Run the Morrow Zig binding tests");
    test_step.dependOn(&run_tests.step);
}
