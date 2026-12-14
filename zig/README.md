# Morrow for Zig

`morrow.zig` wraps the Morrow C ABI (`c/include/morrow.h`) in Zig types. Each handle type (`Sources`, `Program`, `Linker`, `Instance`, `Vm`, `Value`, `Trap`, `Buffer`, `Diagnostics`) owns its C handle and frees it with `deinit()`.

## Run the tests

Build the Rust static library first, then run the Zig tests from this directory:

```sh
cargo build -p morrow-ffi
cd zig
mise x zig@0.16.0 -- zig build test --summary all
```

The build links `../target/debug/libmorrow_ffi.a` by default. To link another build, pass its path:

```sh
mise x zig@0.16.0 -- zig build test -Dmorrow-lib=../target/release/libmorrow_ffi.a
```

On Linux the build links the system `libunwind`, which Rust's standard library needs. It also links with LLD, because Zig 0.16's own ELF linker cannot read the `.sframe` sections in recent glibc startup files.

## Example

```zig
const std = @import("std");
const morrow = @import("morrow");

// `program` is a compiled `morrow.Program`; `ctx` is the owned argument `Value`.

const Host = struct {
    fn branches(_: *Host, _: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {
        _ = try args[0].asStr(); // cwd
        const list = try morrow.Value.list();
        try list.push(try morrow.Value.string("main"));
        return list;
    }
};

var host = Host{};
const linker = try morrow.Linker.init();
defer linker.deinit();
try linker.bind("zdeck.git_branches", Host, &host, Host.branches, null);

const instance = try linker.instantiate(program);
defer instance.deinit();
const vm = try morrow.Vm.init();
defer vm.deinit();

const outcome = try vm.call(instance, "complete", &.{ctx.ref()}, morrow.default_limits);
defer outcome.deinit();
switch (outcome) {
    .ok => |ok| std.debug.print("fuel used: {d}\n", .{ok.stats.fuel_used}),
    .trap => |trap| std.debug.print("trap: {s}\n", .{trap.json()}),
}
```

## Stepped runs and deferred host calls

A stepped run executes a plugin in small fuel slices. An extern declared with `Linker.deferExtern` has no callback: when the plugin calls it, `Vm.step` returns `.host_call`, and the host answers with `Vm.provide`.

```zig
try linker.deferExtern("zdeck.git_branches");
const instance = try linker.instantiate(program);
defer instance.deinit();

_ = try vm.start(instance, "complete", &.{ctx.ref()}, morrow.default_limits);
while (true) {
    const step = try vm.step(1_000); // run about 1,000 fuel, then return
    switch (step) {
        .yielded => {}, // draw a frame, then step again
        .host_call => {
            const call = try vm.pendingCall(); // call.name, call.args
            try vm.provide(try answer(call), 0); // the second argument is extra fuel to charge
        },
        .done => |done| {
            defer done.value.deinit();
            break;
        },
        .trap => |trap| {
            defer trap.deinit();
            return error.PluginTrapped;
        },
    }
}
```

A sliced run uses exactly the same fuel and peak memory as `Vm.call`. `Vm.cancel` abandons a run, and `Vm.provideError` fails the pending call with a `HostError` trap.

## Capability manifests

`Program.reachesJson("complete")` returns a JSON array of every extern an export can call, before the plugin runs. `Program.schemaJson()` returns a JSON manifest of all exports (with their `may_call` lists), externs, and types, plus the SHA-256 of the bytecode.

## Strict configuration

`morrow.Config` composes ordered JSON layers into the typed arguments of a pure export, then runs it under your limits. It needs a library built with `cargo build -p morrow-ffi --features config`. Zig compiles only the functions you call, so other programs link against a default build as before.

```sh
cargo build -p morrow-ffi --features config
cd zig
mise x zig@0.16.0 -- zig build test -Dconfig=true --summary all
```

See [Strict configuration from C, Python, Go and Zig](../docs/configuration-bindings.md).

## Ownership rules

- `Value.push`, `insertInt`, `insertStr`, `record`, and `variant` take ownership of the values you pass in, even when they fail. Do not `deinit()` those values afterwards.
- `ValueRef` is a borrowed view. It stays valid until the owning `Value` is freed or changed.
- A host function returns an owned `Value`, and Morrow takes it. If the function returns an error, the call traps with `HostError`. The trap message is the text passed to `call.setError`, or the error name if the function did not call it.
- The optional `deinit_ctx` argument of `Linker.bind` runs once, after the linker and every instance that uses the binding are freed.
- `Vm.provide` takes ownership of the reply, even when it fails.
- The name and arguments from `Vm.pendingCall` are borrowed. They stay valid until the next `provide`, `provideError`, `cancel`, or `deinit`.
- Calling `Vm.call` from a host function on the same VM returns `error.Reentrant`. So does starting a second run while one is suspended.
