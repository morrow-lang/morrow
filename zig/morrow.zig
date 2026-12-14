//! Idiomatic Zig wrapper over the Morrow C99 ABI (`c/include/morrow.h`).
//!
//! Every handle type owns its C handle and releases it with `deinit()`.
//! Borrowed views (`[]const u8` slices and `ValueRef`) stay valid until the
//! handle they came from is freed or mutated.

const std = @import("std");

pub const c = @cImport({
    @cInclude("morrow.h");
});

pub const abi_version: u32 = c.MORROW_ABI_VERSION;

/// Errors mapped one to one from `morrow_status`.
pub const Error = error{
    InvalidArg,
    Compile,
    Link,
    Trap,
    Type,
    NotFound,
    Reentrant,
    BadBytecode,
    Utf8,
    NonFinite,
    BadState,
    Checkpoint,
    Internal,
};

pub fn check(status: c.morrow_status) Error!void {
    return switch (status) {
        c.MORROW_OK => {},
        c.MORROW_ERR_INVALID_ARG => error.InvalidArg,
        c.MORROW_ERR_COMPILE => error.Compile,
        c.MORROW_ERR_LINK => error.Link,
        c.MORROW_ERR_TRAP => error.Trap,
        c.MORROW_ERR_TYPE => error.Type,
        c.MORROW_ERR_NOT_FOUND => error.NotFound,
        c.MORROW_ERR_REENTRANT => error.Reentrant,
        c.MORROW_ERR_BAD_BYTECODE => error.BadBytecode,
        c.MORROW_ERR_UTF8 => error.Utf8,
        c.MORROW_ERR_NON_FINITE => error.NonFinite,
        c.MORROW_ERR_BAD_STATE => error.BadState,
        c.MORROW_ERR_CHECKPOINT => error.Checkpoint,
        else => error.Internal,
    };
}

pub fn version() u32 {
    return c.morrow_abi_version();
}

/// The calling thread's last recorder, replay, or contract error message. Borrowed until
/// the next such call on this thread; empty after success.
pub fn lastError() []const u8 {
    return fromStr(c.morrow_last_error());
}

fn toStr(text: []const u8) c.morrow_str {
    return .{ .ptr = text.ptr, .len = text.len };
}

fn fromStr(view: c.morrow_str) []const u8 {
    if (view.len == 0) return "";
    return view.ptr[0..view.len];
}

pub const Limits = c.morrow_limits;
pub const Stats = c.morrow_stats;

pub const default_limits = Limits{ .fuel = 100_000, .memory_bytes = 1024 * 1024, .call_depth = 64 };

/// Owned byte buffer returned by encoders and formatters.
pub const Buffer = struct {
    handle: *c.morrow_buffer,

    pub fn bytes(self: Buffer) []const u8 {
        const view = c.morrow_buffer_bytes(self.handle);
        if (view.len == 0) return "";
        return view.ptr[0..view.len];
    }

    pub fn deinit(self: Buffer) void {
        c.morrow_buffer_free(self.handle);
    }
};

/// Compiler diagnostics with canonical JSON.
pub const Diagnostics = struct {
    handle: *c.morrow_diagnostics,

    pub fn count(self: Diagnostics) usize {
        return c.morrow_diagnostics_count(self.handle);
    }

    pub fn json(self: Diagnostics) []const u8 {
        return fromStr(c.morrow_diagnostics_json(self.handle));
    }

    pub fn deinit(self: Diagnostics) void {
        c.morrow_diagnostics_free(self.handle);
    }
};

pub const CompileResult = union(enum) {
    program: Program,
    diagnostics: Diagnostics,
};

/// Named in-memory source modules.
pub const Sources = struct {
    handle: *c.morrow_sources,

    pub fn init() Error!Sources {
        return .{ .handle = c.morrow_sources_new() orelse return error.Internal };
    }

    pub fn deinit(self: Sources) void {
        c.morrow_sources_free(self.handle);
    }

    pub fn add(self: Sources, name: []const u8, text: []const u8) Error!void {
        try check(c.morrow_sources_add(self.handle, toStr(name), toStr(text)));
    }

    /// Compile starting at `root`. Compile errors come back as `.diagnostics`.
    pub fn compile(self: Sources, root: []const u8) Error!CompileResult {
        var program: ?*c.morrow_program = null;
        var diags: ?*c.morrow_diagnostics = null;
        check(c.morrow_compile(self.handle, toStr(root), &program, &diags)) catch |err| switch (err) {
            error.Compile => return .{ .diagnostics = .{ .handle = diags orelse return error.Internal } },
            else => return err,
        };
        return .{ .program = .{ .handle = program orelse return error.Internal } };
    }
};

/// Immutable compiled program.
pub const Program = struct {
    handle: *c.morrow_program,

    pub fn load(image: []const u8) Error!Program {
        var program: ?*c.morrow_program = null;
        try check(c.morrow_program_load(image.ptr, image.len, &program));
        return .{ .handle = program orelse return error.Internal };
    }

    pub fn encode(self: Program) Error!Buffer {
        var buf: ?*c.morrow_buffer = null;
        try check(c.morrow_program_encode(self.handle, &buf));
        return .{ .handle = buf orelse return error.Internal };
    }

    pub fn logicalSize(self: Program) u64 {
        return c.morrow_program_logical_size(self.handle);
    }

    /// Canonical JSON manifest of exports (with the externs each may call), externs,
    /// types, and the program's SHA-256.
    pub fn schemaJson(self: Program) Error!Buffer {
        var buf: ?*c.morrow_buffer = null;
        try check(c.morrow_program_schema_json(self.handle, &buf));
        return .{ .handle = buf orelse return error.Internal };
    }

    /// Sorted JSON array of the qualified extern names `export_name` can reach.
    pub fn reachesJson(self: Program, export_name: []const u8) Error!Buffer {
        var buf: ?*c.morrow_buffer = null;
        try check(c.morrow_program_reaches_json(self.handle, toStr(export_name), &buf));
        return .{ .handle = buf orelse return error.Internal };
    }

    /// Check the program against a `morrow bindgen` contract manifest (its
    /// `contract_json`). A mismatch returns `error.Link` and a malformed manifest
    /// `error.InvalidArg`; `lastError()` then names the first violation.
    pub fn verifyContract(self: Program, contract_json: []const u8) Error!void {
        try check(c.morrow_program_verify_contract_json(self.handle, toStr(contract_json)));
    }

    /// Replay a recorded JSON transcript offline against this program.
    /// Divergence returns `error.BadState`.
    pub fn replayJson(self: Program, transcript_json: []const u8) Error!Buffer {
        var buf: ?*c.morrow_buffer = null;
        try check(c.morrow_replay_json(self.handle, toStr(transcript_json), &buf));
        return .{ .handle = buf orelse return error.Internal };
    }

    pub fn deinit(self: Program) void {
        c.morrow_program_free(self.handle);
    }
};

/// Context handed to a host function while it runs.
pub const Call = struct {
    handle: *c.morrow_call,
    message_set: *bool,

    /// Charge extra fuel. Returns `error.Trap` once the budget is exhausted.
    pub fn chargeFuel(self: Call, amount: u64) Error!void {
        try check(c.morrow_call_charge_fuel(self.handle, amount));
    }

    /// Set the `HostError` trap message used when the host function fails.
    pub fn setError(self: Call, message: []const u8) void {
        self.message_set.* = true;
        c.morrow_call_set_error(self.handle, toStr(message));
    }
};

/// Signature of a Zig host function bound with `Linker.bind`.
pub fn HostFn(comptime Context: type) type {
    return fn (ctx: *Context, call: Call, args: []const ValueRef) anyerror!Value;
}

/// Registry of host functions.
pub const Linker = struct {
    handle: *c.morrow_linker,

    pub fn init() Error!Linker {
        return .{ .handle = c.morrow_linker_new() orelse return error.Internal };
    }

    pub fn deinit(self: Linker) void {
        c.morrow_linker_free(self.handle);
    }

    /// Bind a raw C callback. Ownership of `userdata` moves to Morrow even on failure.
    pub fn bindRaw(
        self: Linker,
        qualified_name: []const u8,
        func: c.morrow_host_fn,
        userdata: ?*anyopaque,
        drop: c.morrow_drop_fn,
    ) Error!void {
        try check(c.morrow_linker_bind(self.handle, toStr(qualified_name), func, userdata, drop));
    }

    /// Bind `func` to `qualified_name` (for example `"zdeck.git_branches"`).
    ///
    /// `func` receives `ctx`. When it returns an error, the error name becomes the
    /// `HostError` message unless the function called `call.setError` first.
    /// `deinit_ctx`, when given, runs once after the linker and every instance using
    /// the binding are freed.
    pub fn bind(
        self: Linker,
        qualified_name: []const u8,
        comptime Context: type,
        ctx: *Context,
        comptime func: HostFn(Context),
        comptime deinit_ctx: ?fn (*Context) void,
    ) Error!void {
        const T = struct {
            fn trampoline(
                userdata: ?*anyopaque,
                raw_call: ?*c.morrow_call,
                args: [*c]const ?*const c.morrow_value,
                argc: usize,
                out_result: [*c]?*c.morrow_value,
            ) callconv(.c) c.morrow_status {
                const context: *Context = @ptrCast(@alignCast(userdata orelse return c.MORROW_ERR_INVALID_ARG));
                var message_set = false;
                const call = Call{
                    .handle = raw_call orelse return c.MORROW_ERR_INVALID_ARG,
                    .message_set = &message_set,
                };
                const refs: []const ValueRef = if (argc == 0) &.{} else @as([*]const ValueRef, @ptrCast(args))[0..argc];
                const result = func(context, call, refs) catch |err| {
                    if (!message_set) call.setError(@errorName(err));
                    // Any non-zero status makes the VM trap with `HostError`.
                    return c.MORROW_ERR_INVALID_ARG;
                };
                out_result.* = result.handle;
                return c.MORROW_OK;
            }

            fn drop(userdata: ?*anyopaque) callconv(.c) void {
                if (deinit_ctx) |d| d(@ptrCast(@alignCast(userdata.?)));
            }
        };
        try self.bindRaw(qualified_name, T.trampoline, ctx, if (deinit_ctx != null) T.drop else null);
    }

    /// Declare `qualified_name` as deferred: a stepped run stops with `.host_call` when it
    /// is called, and the host answers with `Vm.provide`. No callback is involved.
    pub fn deferExtern(self: Linker, qualified_name: []const u8) Error!void {
        try check(c.morrow_linker_defer(self.handle, toStr(qualified_name)));
    }

    pub fn instantiate(self: Linker, program: Program) Error!Instance {
        var instance: ?*c.morrow_instance = null;
        try check(c.morrow_linker_instantiate(self.handle, program.handle, &instance));
        return .{ .handle = instance orelse return error.Internal };
    }
};

/// Program linked against host functions.
pub const Instance = struct {
    handle: *c.morrow_instance,

    pub fn deinit(self: Instance) void {
        c.morrow_instance_free(self.handle);
    }
};

/// Runtime trap with kind, message, JSON, and stats.
pub const Trap = struct {
    handle: *c.morrow_trap,

    pub const Kind = enum(c_uint) {
        none = c.MORROW_TRAP_NONE,
        out_of_fuel = c.MORROW_TRAP_OUT_OF_FUEL,
        out_of_memory = c.MORROW_TRAP_OUT_OF_MEMORY,
        call_depth_exceeded = c.MORROW_TRAP_CALL_DEPTH_EXCEEDED,
        integer_overflow = c.MORROW_TRAP_INTEGER_OVERFLOW,
        division_by_zero = c.MORROW_TRAP_DIVISION_BY_ZERO,
        float_not_finite = c.MORROW_TRAP_FLOAT_NOT_FINITE,
        index_out_of_bounds = c.MORROW_TRAP_INDEX_OUT_OF_BOUNDS,
        key_not_found = c.MORROW_TRAP_KEY_NOT_FOUND,
        host_error = c.MORROW_TRAP_HOST_ERROR,
        host_type_mismatch = c.MORROW_TRAP_HOST_TYPE_MISMATCH,
        bad_bytecode = c.MORROW_TRAP_BAD_BYTECODE,
        assertion_failed = c.MORROW_TRAP_ASSERTION_FAILED,
    };

    pub fn kind(self: Trap) Kind {
        return @enumFromInt(c.morrow_trap_kind_get(self.handle));
    }

    pub fn message(self: Trap) []const u8 {
        return fromStr(c.morrow_trap_message(self.handle));
    }

    pub fn json(self: Trap) []const u8 {
        return fromStr(c.morrow_trap_json(self.handle));
    }

    pub fn stats(self: Trap) Stats {
        return c.morrow_trap_stats(self.handle);
    }

    pub fn deinit(self: Trap) void {
        c.morrow_trap_free(self.handle);
    }
};

pub const Outcome = union(enum) {
    ok: struct { value: Value, stats: Stats },
    trap: Trap,

    pub fn deinit(self: Outcome) void {
        switch (self) {
            .ok => |ok| ok.value.deinit(),
            .trap => |trap| trap.deinit(),
        }
    }
};

/// Result of `Vm.start`: the run is ready to step, or importing the arguments trapped.
pub const Start = union(enum) {
    started,
    trap: Trap,
};

/// Result of one `Vm.step` slice.
pub const Step = union(enum) {
    /// The run finished; release `value` with `deinit()`.
    done: struct { value: Value, stats: Stats },
    /// The slice's fuel is used up; call `step` again.
    yielded,
    /// A deferred extern was called; inspect it with `pendingCall` and answer with
    /// `provide` or `provideError`.
    host_call,
    /// The run trapped and has ended.
    trap: Trap,

    pub fn deinit(self: Step) void {
        switch (self) {
            .done => |done| done.value.deinit(),
            .trap => |trap| trap.deinit(),
            .yielded, .host_call => {},
        }
    }
};

/// A deferred host call the run is waiting on. Borrowed from the VM until the next
/// `provide`, `provideError`, `cancel`, or `deinit`.
pub const PendingCall = struct {
    name: []const u8,
    args: []const ValueRef,
};

/// Reusable virtual machine.
pub const Vm = struct {
    handle: *c.morrow_vm,

    pub fn init() Error!Vm {
        return .{ .handle = c.morrow_vm_new() orelse return error.Internal };
    }

    pub fn deinit(self: Vm) void {
        c.morrow_vm_free(self.handle);
    }

    /// Call `export_name`. Traps come back as `.trap`; other failures are errors.
    pub fn call(
        self: Vm,
        instance: Instance,
        export_name: []const u8,
        args: []const ValueRef,
        limits: ?Limits,
    ) Error!Outcome {
        var result: ?*c.morrow_value = null;
        var trap: ?*c.morrow_trap = null;
        var stats: Stats = undefined;
        const limits_ptr: ?*const Limits = if (limits) |*l| l else null;
        check(c.morrow_vm_call(
            self.handle,
            instance.handle,
            toStr(export_name),
            @ptrCast(args.ptr),
            args.len,
            limits_ptr,
            &result,
            &trap,
            &stats,
        )) catch |err| switch (err) {
            error.Trap => return .{ .trap = .{ .handle = trap orelse return error.Internal } },
            else => return err,
        };
        return .{ .ok = .{ .value = .{ .handle = result orelse return error.Internal }, .stats = stats } };
    }

    /// Begin a stepped run of `export_name`. The VM keeps its own reference to `instance`.
    pub fn start(
        self: Vm,
        instance: Instance,
        export_name: []const u8,
        args: []const ValueRef,
        limits: ?Limits,
    ) Error!Start {
        var trap: ?*c.morrow_trap = null;
        const limits_ptr: ?*const Limits = if (limits) |*l| l else null;
        check(c.morrow_vm_start(
            self.handle,
            instance.handle,
            toStr(export_name),
            @ptrCast(args.ptr),
            args.len,
            limits_ptr,
            &trap,
        )) catch |err| switch (err) {
            error.Trap => return .{ .trap = .{ .handle = trap orelse return error.Internal } },
            else => return err,
        };
        return .started;
    }

    /// Run until done, a trap, a deferred host call, or `slice_fuel` fuel is used.
    pub fn step(self: Vm, slice_fuel: u64) Error!Step {
        var kind: c.morrow_step_kind = c.MORROW_STEP_DONE;
        var result: ?*c.morrow_value = null;
        var trap: ?*c.morrow_trap = null;
        var stats: Stats = undefined;
        check(c.morrow_vm_resume(self.handle, slice_fuel, &kind, &result, &trap, &stats)) catch |err| switch (err) {
            error.Trap => return .{ .trap = .{ .handle = trap orelse return error.Internal } },
            else => return err,
        };
        return switch (kind) {
            c.MORROW_STEP_DONE => .{ .done = .{ .value = .{ .handle = result orelse return error.Internal }, .stats = stats } },
            c.MORROW_STEP_YIELDED => .yielded,
            c.MORROW_STEP_HOST_CALL => .host_call,
            else => error.Internal,
        };
    }

    /// The deferred host call the run is waiting on.
    pub fn pendingCall(self: Vm) Error!PendingCall {
        var name: c.morrow_str = undefined;
        var args: [*c]const ?*const c.morrow_value = null;
        var argc: usize = 0;
        try check(c.morrow_vm_pending_call(self.handle, &name, &args, &argc));
        const refs: []const ValueRef = if (argc == 0) &.{} else @as([*]const ValueRef, @ptrCast(args))[0..argc];
        return .{ .name = fromStr(name), .args = refs };
    }

    /// Answer the pending host call; takes ownership of `reply`, also on failure.
    /// `host_fuel` is charged as if a callback had called `Call.chargeFuel`.
    /// Returns `error.Trap` when the run traps; the next `step` returns that trap.
    pub fn provide(self: Vm, reply: Value, host_fuel: u64) Error!void {
        try check(c.morrow_vm_provide(self.handle, reply.handle, host_fuel));
    }

    /// Fail the pending host call with a `HostError` trap; the next `step` returns it.
    pub fn provideError(self: Vm, message: []const u8) Error!void {
        try check(c.morrow_vm_provide_error(self.handle, toStr(message)));
    }

    /// Abandon the active run, if any.
    pub fn cancel(self: Vm) void {
        c.morrow_vm_cancel(self.handle);
    }

    /// Enable or disable flight recording for subsequent runs on this VM.
    pub fn setRecording(self: Vm, enabled: bool) Error!void {
        try check(c.morrow_vm_set_recording(self.handle, enabled));
    }

    /// Take the most recent completed transcript JSON. Returns `error.NotFound` when empty.
    pub fn takeTranscriptJson(self: Vm) Error!Buffer {
        var buf: ?*c.morrow_buffer = null;
        try check(c.morrow_vm_take_transcript_json(self.handle, &buf));
        return .{ .handle = buf orelse return error.Internal };
    }
};

pub const ValueKind = enum(c_uint) {
    unit = c.MORROW_VAL_UNIT,
    bool = c.MORROW_VAL_BOOL,
    int = c.MORROW_VAL_INT,
    float = c.MORROW_VAL_FLOAT,
    string = c.MORROW_VAL_STRING,
    list = c.MORROW_VAL_LIST,
    map = c.MORROW_VAL_MAP,
    record = c.MORROW_VAL_RECORD,
    variant = c.MORROW_VAL_VARIANT,
};

pub const MapKey = union(enum) {
    int: i64,
    string: []const u8,
};

pub const MapEntry = struct {
    key: MapKey,
    value: ValueRef,
};

/// Borrowed, read-only view of a value. Never freed by the holder.
pub const ValueRef = extern struct {
    handle: *const c.morrow_value,

    pub fn kind(self: ValueRef) ValueKind {
        return @enumFromInt(c.morrow_value_kind_get(self.handle));
    }

    pub fn asBool(self: ValueRef) Error!bool {
        var out: bool = false;
        try check(c.morrow_value_as_bool(self.handle, &out));
        return out;
    }

    pub fn asInt(self: ValueRef) Error!i64 {
        var out: i64 = 0;
        try check(c.morrow_value_as_int(self.handle, &out));
        return out;
    }

    pub fn asFloat(self: ValueRef) Error!f64 {
        var out: f64 = 0;
        try check(c.morrow_value_as_float(self.handle, &out));
        return out;
    }

    pub fn asStr(self: ValueRef) Error![]const u8 {
        var out: c.morrow_str = undefined;
        try check(c.morrow_value_as_str(self.handle, &out));
        return fromStr(out);
    }

    /// Elements, entries, fields, or string bytes; `0` for scalars.
    pub fn len(self: ValueRef) usize {
        return c.morrow_value_len(self.handle);
    }

    pub fn listGet(self: ValueRef, index: usize) ?ValueRef {
        const ptr = c.morrow_value_list_get(self.handle, index) orelse return null;
        return .{ .handle = ptr };
    }

    pub fn field(self: ValueRef, index: usize) ?ValueRef {
        const ptr = c.morrow_value_field_get(self.handle, index) orelse return null;
        return .{ .handle = ptr };
    }

    pub fn mapEntry(self: ValueRef, index: usize) Error!MapEntry {
        var key_kind: c.morrow_value_kind = undefined;
        var int_key: i64 = 0;
        var str_key: c.morrow_str = undefined;
        var value: ?*const c.morrow_value = null;
        try check(c.morrow_value_map_entry(self.handle, index, &key_kind, &int_key, &str_key, &value));
        const key: MapKey = if (key_kind == c.MORROW_VAL_INT) .{ .int = int_key } else .{ .string = fromStr(str_key) };
        return .{ .key = key, .value = .{ .handle = value orelse return error.Internal } };
    }

    pub fn typeName(self: ValueRef) Error![]const u8 {
        var out: c.morrow_str = undefined;
        try check(c.morrow_value_type_name(self.handle, &out));
        return fromStr(out);
    }

    pub fn variantName(self: ValueRef) Error![]const u8 {
        var out: c.morrow_str = undefined;
        try check(c.morrow_value_variant_name(self.handle, &out));
        return fromStr(out);
    }

    /// Canonical printable form, for example `Point(1, 2.0)`.
    pub fn formatCanonical(self: ValueRef) Error!Buffer {
        var buf: ?*c.morrow_buffer = null;
        try check(c.morrow_value_format_canonical(self.handle, &buf));
        return .{ .handle = buf orelse return error.Internal };
    }
};

/// Owned value tree. Pass it to a container constructor to transfer ownership,
/// otherwise release it with `deinit()`.
pub const Value = extern struct {
    handle: *c.morrow_value,

    fn wrap(ptr: ?*c.morrow_value) Error!Value {
        return .{ .handle = ptr orelse return error.Internal };
    }

    pub fn unit() Error!Value {
        return wrap(c.morrow_value_unit());
    }

    pub fn boolean(v: bool) Error!Value {
        return wrap(c.morrow_value_bool(v));
    }

    pub fn int(v: i64) Error!Value {
        return wrap(c.morrow_value_int(v));
    }

    pub fn float(v: f64) Error!Value {
        var out: ?*c.morrow_value = null;
        try check(c.morrow_value_float(v, &out));
        return wrap(out);
    }

    pub fn string(text: []const u8) Error!Value {
        var out: ?*c.morrow_value = null;
        try check(c.morrow_value_string(toStr(text), &out));
        return wrap(out);
    }

    pub fn list() Error!Value {
        return wrap(c.morrow_value_list_new());
    }

    pub fn map() Error!Value {
        return wrap(c.morrow_value_map_new());
    }

    /// Create a record; takes ownership of every field, also on failure.
    pub fn record(type_name: []const u8, fields: []const Value) Error!Value {
        var out: ?*c.morrow_value = null;
        try check(c.morrow_value_record_new(toStr(type_name), @ptrCast(fields.ptr), fields.len, &out));
        return wrap(out);
    }

    /// Create an enum variant; takes ownership of every field, also on failure.
    pub fn variant(type_name: []const u8, variant_name: []const u8, fields: []const Value) Error!Value {
        var out: ?*c.morrow_value = null;
        try check(c.morrow_value_variant_new(toStr(type_name), toStr(variant_name), @ptrCast(fields.ptr), fields.len, &out));
        return wrap(out);
    }

    /// Append to a list; takes ownership of `elem`, also on failure.
    pub fn push(self: Value, elem: Value) Error!void {
        try check(c.morrow_value_list_push(self.handle, elem.handle));
    }

    /// Insert into an `Int`-keyed map; takes ownership of `val`, also on failure.
    pub fn insertInt(self: Value, key: i64, val: Value) Error!void {
        try check(c.morrow_value_map_insert_int(self.handle, key, val.handle));
    }

    /// Insert into a `String`-keyed map; takes ownership of `val`, also on failure.
    pub fn insertStr(self: Value, key: []const u8, val: Value) Error!void {
        try check(c.morrow_value_map_insert_str(self.handle, toStr(key), val.handle));
    }

    pub fn ref(self: Value) ValueRef {
        return .{ .handle = self.handle };
    }

    pub fn deinit(self: Value) void {
        c.morrow_value_free(self.handle);
    }
};

// ---------------------------------------------------------------------------
// Strict configuration. Needs a library built with
// `cargo build -p morrow-ffi --features config`; nothing here is linked unless used.
// ---------------------------------------------------------------------------

/// One named sparse JSON document of export arguments. Both slices are borrowed for a call.
pub const ConfigLayer = c.morrow_config_layer;

pub fn configLayer(name: []const u8, json: []const u8) ConfigLayer {
    return .{ .name = toStr(name), .json = toStr(json) };
}

pub const ConfigFormat = enum(u32) {
    json = c.MORROW_CONFIG_JSON,
    json_pretty = c.MORROW_CONFIG_JSON_PRETTY,
    yaml = c.MORROW_CONFIG_YAML,
    toml = c.MORROW_CONFIG_TOML,
    kdl = c.MORROW_CONFIG_KDL,
};

pub const ConfigOptions = struct {
    /// Reject distinct explicit writes to one input leaf.
    deny_conflicts: bool = false,
    /// Bounds for the export's run; `null` uses the library defaults.
    limits: ?Limits = null,
    format: ConfigFormat = .json,

    fn flags(self: ConfigOptions) u32 {
        return if (self.deny_conflicts) c.MORROW_CONFIG_DENY_CONFLICTS else 0;
    }
};

pub const ConfigCompileResult = union(enum) {
    config: Config,
    diagnostics: Diagnostics,
};

/// Result of `Config.explainJson`. `.rejected` holds the JSON error report
/// (`{"kind","message","path","layer","previous_layer"}`).
pub const ConfigReport = union(enum) {
    ok: Buffer,
    rejected: Buffer,

    pub fn deinit(self: ConfigReport) void {
        switch (self) {
            inline else => |buf| buf.deinit(),
        }
    }
};

/// Result of `Config.evaluate` or `ConfigSession.evaluate` / `call`. Rejected input
/// and `Err` results come back as `.rejected` with the JSON error report.
pub const ConfigOutcome = union(enum) {
    ok: struct { value: Value, text: Buffer, stats: Stats, cache_hit: bool = false },
    trap: Trap,
    rejected: Buffer,

    pub fn deinit(self: ConfigOutcome) void {
        switch (self) {
            .ok => |ok| {
                ok.value.deinit();
                ok.text.deinit();
            },
            .trap => |trap| trap.deinit(),
            .rejected => |buf| buf.deinit(),
        }
    }
};

pub const config_session_default_bytes: usize = c.MORROW_CONFIG_SESSION_DEFAULT_BYTES;

pub const ConfigCacheStats = struct {
    hits: u64,
    misses: u64,
    evictions: u64,
    refused: u64,
    oversized: u64,
    cached_results: u64,
    retained_bytes: u64,
};

pub const ConfigSessionOptions = struct {
    /// Max cached entries. Zero disables caching while still reusing the VM and plan.
    capacity: usize = 0,
    /// Retained value-weight ceiling in bytes (defaults to 16 MiB).
    max_bytes: usize = config_session_default_bytes,
};

/// A configuration compiled once with its source defaults and integer bounds.
pub const Config = struct {
    handle: *c.morrow_config,

    /// Compile `sources` from `root`. Compile errors come back as `.diagnostics`.
    pub fn compile(sources: Sources, root: []const u8) Error!ConfigCompileResult {
        var config: ?*c.morrow_config = null;
        var diags: ?*c.morrow_diagnostics = null;
        check(c.morrow_config_compile(sources.handle, toStr(root), &config, &diags)) catch |err| switch (err) {
            error.Compile => return .{ .diagnostics = .{ .handle = diags orelse return error.Internal } },
            else => return err,
        };
        return .{ .config = .{ .handle = config orelse return error.Internal } };
    }

    pub fn deinit(self: Config) void {
        c.morrow_config_free(self.handle);
    }

    /// The compiled image as an independently owned `Program`.
    pub fn program(self: Config) Error!Program {
        var out: ?*c.morrow_program = null;
        try check(c.morrow_config_program(self.handle, &out));
        return .{ .handle = out orelse return error.Internal };
    }

    /// JSON Schema (draft 2020-12) of one complete input document for `export_name`.
    pub fn inputSchemaJson(self: Config, export_name: []const u8) Error!Buffer {
        var out: ?*c.morrow_buffer = null;
        try check(c.morrow_config_input_schema_json(self.handle, toStr(export_name), &out));
        return .{ .handle = out orelse return error.Internal };
    }

    /// JSON Schema for successful strict output.
    pub fn outputSchemaJson(self: Config, export_name: []const u8) Error!Buffer {
        var out: ?*c.morrow_buffer = null;
        try check(c.morrow_config_output_schema_json(self.handle, toStr(export_name), &out));
        return .{ .handle = out orelse return error.Internal };
    }

    /// Every write to the input leaf `path` (e.g. "web.port") across `layers`.
    pub fn explainJson(
        self: Config,
        export_name: []const u8,
        layers: []const ConfigLayer,
        path: []const u8,
        deny_conflicts: bool,
    ) Error!ConfigReport {
        var out: ?*c.morrow_buffer = null;
        var report: ?*c.morrow_buffer = null;
        const opts = ConfigOptions{ .deny_conflicts = deny_conflicts };
        check(c.morrow_config_explain_json(
            self.handle,
            toStr(export_name),
            layers.ptr,
            layers.len,
            opts.flags(),
            toStr(path),
            &out,
            &report,
        )) catch |err| {
            if (report) |r| return .{ .rejected = .{ .handle = r } };
            return err;
        };
        return .{ .ok = .{ .handle = out orelse return error.Internal } };
    }

    /// Compare plans with and without a single layer under equal limits.
    pub fn layerEffectJson(
        self: Config,
        export_name: []const u8,
        layers: []const ConfigLayer,
        layer: []const u8,
        opts: ConfigOptions,
    ) Error!ConfigReport {
        var out: ?*c.morrow_buffer = null;
        var report: ?*c.morrow_buffer = null;
        const limits_ptr: ?*const Limits = if (opts.limits) |*l| l else null;
        check(c.morrow_config_layer_effect_json(
            self.handle,
            toStr(export_name),
            layers.ptr,
            layers.len,
            opts.flags(),
            toStr(layer),
            limits_ptr,
            &out,
            &report,
        )) catch |err| {
            if (report) |r| return .{ .rejected = .{ .handle = r } };
            return err;
        };
        return .{ .ok = .{ .handle = out orelse return error.Internal } };
    }

    /// Compose `layers` in order and run the pure `export_name`.
    pub fn evaluate(
        self: Config,
        export_name: []const u8,
        layers: []const ConfigLayer,
        options: ConfigOptions,
    ) Error!ConfigOutcome {
        var text: ?*c.morrow_buffer = null;
        var value: ?*c.morrow_value = null;
        var stats: Stats = undefined;
        var trap: ?*c.morrow_trap = null;
        var report: ?*c.morrow_buffer = null;
        const limits_ptr: ?*const Limits = if (options.limits) |*l| l else null;
        check(c.morrow_config_evaluate(
            self.handle,
            toStr(export_name),
            layers.ptr,
            layers.len,
            options.flags(),
            limits_ptr,
            @intFromEnum(options.format),
            &text,
            &value,
            &stats,
            &trap,
            &report,
        )) catch |err| {
            if (trap) |t| {
                if (report) |r| c.morrow_buffer_free(r);
                return .{ .trap = .{ .handle = t } };
            }
            if (report) |r| return .{ .rejected = .{ .handle = r } };
            return err;
        };
        return .{ .ok = .{
            .value = .{ .handle = value orelse return error.Internal },
            .text = .{ .handle = text orelse return error.Internal },
            .stats = stats,
        } };
    }

    /// Create a reusable `ConfigSession` tied to this compiled configuration.
    pub fn session(self: Config, options: ConfigSessionOptions) Error!ConfigSession {
        return ConfigSession.init(self, options);
    }
};

/// Reusable pure configuration session with a bounded LRU result cache.
/// Reuses one immutable program's execution plan and VM across calls.
pub const ConfigSession = struct {
    handle: *c.morrow_config_session,

    /// Create a session tied to `config` (supports both `evaluate` and `call`).
    /// Stays valid after `config.deinit()`.
    pub fn init(config: Config, options: ConfigSessionOptions) Error!ConfigSession {
        var out: ?*c.morrow_config_session = null;
        try check(c.morrow_config_session_new(config.handle, options.capacity, options.max_bytes, &out));
        return .{ .handle = out orelse return error.Internal };
    }

    /// Create a session tied to an ordinary `program` image (supports `call`).
    /// Stays valid after `program.deinit()`.
    pub fn initProgram(program: Program, options: ConfigSessionOptions) Error!ConfigSession {
        var out: ?*c.morrow_config_session = null;
        try check(c.morrow_config_session_from_program(program.handle, options.capacity, options.max_bytes, &out));
        return .{ .handle = out orelse return error.Internal };
    }

    pub fn deinit(self: ConfigSession) void {
        c.morrow_config_session_free(self.handle);
    }

    /// Copy cumulative cache counters and current occupancy.
    pub fn stats(self: ConfigSession) Error!ConfigCacheStats {
        var raw: c.morrow_config_cache_stats = undefined;
        try check(c.morrow_config_session_stats(self.handle, &raw));
        return .{
            .hits = raw.hits,
            .misses = raw.misses,
            .evictions = raw.evictions,
            .refused = raw.refused,
            .oversized = raw.oversized,
            .cached_results = raw.cached_results,
            .retained_bytes = raw.retained_bytes,
        };
    }

    /// Drop all cached entries and reset `retained_bytes` to zero.
    pub fn clear(self: ConfigSession) void {
        c.morrow_config_session_clear(self.handle);
    }

    /// Compose `layers` and run the pure `export_name` through this session's cache.
    pub fn evaluate(
        self: ConfigSession,
        export_name: []const u8,
        layers: []const ConfigLayer,
        options: ConfigOptions,
    ) Error!ConfigOutcome {
        var text: ?*c.morrow_buffer = null;
        var value: ?*c.morrow_value = null;
        var run_stats: Stats = undefined;
        var hit: bool = false;
        var trap: ?*c.morrow_trap = null;
        var report: ?*c.morrow_buffer = null;
        const limits_ptr: ?*const Limits = if (options.limits) |*l| l else null;
        check(c.morrow_config_session_evaluate(
            self.handle,
            toStr(export_name),
            layers.ptr,
            layers.len,
            options.flags(),
            limits_ptr,
            @intFromEnum(options.format),
            &text,
            &value,
            &run_stats,
            &hit,
            &trap,
            &report,
        )) catch |err| {
            if (trap) |t| {
                if (report) |r| c.morrow_buffer_free(r);
                return .{ .trap = .{ .handle = t } };
            }
            if (report) |r| return .{ .rejected = .{ .handle = r } };
            return err;
        };
        return .{ .ok = .{
            .value = .{ .handle = value orelse return error.Internal },
            .text = .{ .handle = text orelse return error.Internal },
            .stats = run_stats,
            .cache_hit = hit,
        } };
    }

    /// Run the pure `export_name` with borrowed typed `args` through this session's cache.
    pub fn call(
        self: ConfigSession,
        export_name: []const u8,
        args: []const ValueRef,
        options: ConfigOptions,
    ) Error!ConfigOutcome {
        var text: ?*c.morrow_buffer = null;
        var value: ?*c.morrow_value = null;
        var run_stats: Stats = undefined;
        var hit: bool = false;
        var trap: ?*c.morrow_trap = null;
        var report: ?*c.morrow_buffer = null;
        const limits_ptr: ?*const Limits = if (options.limits) |*l| l else null;
        check(c.morrow_config_session_call(
            self.handle,
            toStr(export_name),
            @ptrCast(args.ptr),
            args.len,
            limits_ptr,
            @intFromEnum(options.format),
            &text,
            &value,
            &run_stats,
            &hit,
            &trap,
            &report,
        )) catch |err| {
            if (trap) |t| {
                if (report) |r| c.morrow_buffer_free(r);
                return .{ .trap = .{ .handle = t } };
            }
            if (report) |r| return .{ .rejected = .{ .handle = r } };
            return err;
        };
        return .{ .ok = .{
            .value = .{ .handle = value orelse return error.Internal },
            .text = .{ .handle = text orelse return error.Internal },
            .stats = run_stats,
            .cache_hit = hit,
        } };
    }
};
