/**
 * Idiomatic D RAII wrapper over the Morrow C99 ABI (`c/include/morrow.h`).
 *
 * - Owning handles (`SourceSet`, `Program`, `Linker`, `Instance`, `Vm`, `Value`)
 *   are non-copyable structs that free their C handle in `~this()`.
 * - `ValueRef` is a borrowed read-only view valid while its owner lives.
 * - Host functions never cross the C ABI as function pointers. `Linker.bind`
 *   defers the extern and stores a D delegate; `Vm.call` drives the stepped
 *   API (`start`, `resume`, `pendingCall`, `provide`, `provideError`).
 */
module morrow;

public import morrow.c : MORROW_ABI_VERSION;
import morrow.c;

import std.algorithm.mutation : move;
import std.conv : to;

/// The ABI version of the linked `libmorrow_ffi` library.
uint abiVersion() @nogc nothrow {
    return morrow_abi_version();
}

/// Status codes mapped one-to-one from `morrow_status`.
enum Status : int {
    ok = morrow_status.MORROW_OK,
    invalidArg = morrow_status.MORROW_ERR_INVALID_ARG,
    compile = morrow_status.MORROW_ERR_COMPILE,
    link = morrow_status.MORROW_ERR_LINK,
    trap = morrow_status.MORROW_ERR_TRAP,
    type = morrow_status.MORROW_ERR_TYPE,
    notFound = morrow_status.MORROW_ERR_NOT_FOUND,
    reentrant = morrow_status.MORROW_ERR_REENTRANT,
    badBytecode = morrow_status.MORROW_ERR_BAD_BYTECODE,
    utf8 = morrow_status.MORROW_ERR_UTF8,
    nonFinite = morrow_status.MORROW_ERR_NON_FINITE,
    badState = morrow_status.MORROW_ERR_BAD_STATE,
    checkpoint = morrow_status.MORROW_ERR_CHECKPOINT,
    internal = morrow_status.MORROW_ERR_INTERNAL,
}

/// Runtime trap categories mapped one-to-one from `morrow_trap_kind`.
enum TrapKind : int {
    none = morrow_trap_kind.MORROW_TRAP_NONE,
    outOfFuel = morrow_trap_kind.MORROW_TRAP_OUT_OF_FUEL,
    outOfMemory = morrow_trap_kind.MORROW_TRAP_OUT_OF_MEMORY,
    callDepthExceeded = morrow_trap_kind.MORROW_TRAP_CALL_DEPTH_EXCEEDED,
    integerOverflow = morrow_trap_kind.MORROW_TRAP_INTEGER_OVERFLOW,
    divisionByZero = morrow_trap_kind.MORROW_TRAP_DIVISION_BY_ZERO,
    floatNotFinite = morrow_trap_kind.MORROW_TRAP_FLOAT_NOT_FINITE,
    indexOutOfBounds = morrow_trap_kind.MORROW_TRAP_INDEX_OUT_OF_BOUNDS,
    keyNotFound = morrow_trap_kind.MORROW_TRAP_KEY_NOT_FOUND,
    hostError = morrow_trap_kind.MORROW_TRAP_HOST_ERROR,
    hostTypeMismatch = morrow_trap_kind.MORROW_TRAP_HOST_TYPE_MISMATCH,
    badBytecode = morrow_trap_kind.MORROW_TRAP_BAD_BYTECODE,
    assertionFailed = morrow_trap_kind.MORROW_TRAP_ASSERTION_FAILED,
}

/// Outcome of one stepped `Vm.resume` call.
enum StepKind : int {
    done = morrow_step_kind.MORROW_STEP_DONE,
    yielded = morrow_step_kind.MORROW_STEP_YIELDED,
    hostCall = morrow_step_kind.MORROW_STEP_HOST_CALL,
}

/// Shape of a Morrow host value.
enum ValueKind : int {
    unit = morrow_value_kind.MORROW_VAL_UNIT,
    boolean = morrow_value_kind.MORROW_VAL_BOOL,
    integer = morrow_value_kind.MORROW_VAL_INT,
    floating = morrow_value_kind.MORROW_VAL_FLOAT,
    string_ = morrow_value_kind.MORROW_VAL_STRING,
    list = morrow_value_kind.MORROW_VAL_LIST,
    map = morrow_value_kind.MORROW_VAL_MAP,
    record = morrow_value_kind.MORROW_VAL_RECORD,
    variant = morrow_value_kind.MORROW_VAL_VARIANT,
}

/// Per-call resource budgets.
struct Limits {
    ulong fuel = 100_000;
    ulong memoryBytes = 1024 * 1024;
    uint callDepth = 64;

    package morrow_limits toC() const @nogc nothrow {
        return morrow_limits(fuel, memoryBytes, callDepth);
    }
}

/// Deterministic resource counters reported when a run finishes or traps.
struct Stats {
    ulong fuelUsed = 0;
    ulong memPeak = 0;

    package static Stats fromC(morrow_stats s) @nogc nothrow {
        return Stats(s.fuel_used, s.mem_peak);
    }
}

/// Owned snapshot of a VM runtime trap.
struct TrapInfo {
    TrapKind kind = TrapKind.none;
    string message;
    string json;
    Stats stats;
}

/// Exception thrown when a Morrow API call fails or a VM run traps.
class MorrowException : Exception {
    Status status;
    bool hasTrap;
    TrapInfo trap;
    string diagnosticsJson;

    this(Status status, string msg, string file = __FILE__, size_t line = __LINE__) {
        super(msg, file, line);
        this.status = status;
    }

    static MorrowException compileError(string diagsJson, string file = __FILE__, size_t line = __LINE__) {
        auto ex = new MorrowException(Status.compile, diagsJson, file, line);
        ex.diagnosticsJson = diagsJson;
        return ex;
    }

    static MorrowException trapError(TrapInfo info, string file = __FILE__, size_t line = __LINE__) {
        auto ex = new MorrowException(Status.trap, info.message, file, line);
        ex.hasTrap = true;
        ex.trap = info;
        return ex;
    }
}

/// Exception a bound D host delegate can throw to fail its call with a `HostError` trap.
class HostCallException : Exception {
    this(string msg, string file = __FILE__, size_t line = __LINE__) {
        super(msg, file, line);
    }
}

private morrow_str toCStr(const(char)[] s) @nogc nothrow {
    return morrow_str(s.length == 0 ? null : s.ptr, s.length);
}

private const(char)[] borrowCStr(morrow_str s) @nogc nothrow {
    if (s.ptr is null || s.len == 0) {
        return "";
    }
    return s.ptr[0 .. s.len];
}

private string copyCStr(morrow_str s) {
    return borrowCStr(s).idup;
}

private ubyte[] takeBufferBytes(morrow_buffer* buf) {
    scope (exit) morrow_buffer_free(buf);
    auto b = morrow_buffer_bytes(buf);
    if (b.ptr is null || b.len == 0) {
        return [];
    }
    return b.ptr[0 .. b.len].dup;
}

private string takeBufferString(morrow_buffer* buf) {
    scope (exit) morrow_buffer_free(buf);
    auto b = morrow_buffer_bytes(buf);
    if (b.ptr is null || b.len == 0) {
        return "";
    }
    return (cast(const(char)*) b.ptr)[0 .. b.len].idup;
}

private TrapInfo takeTrap(morrow_trap* raw) {
    scope (exit) morrow_trap_free(raw);
    TrapInfo info;
    info.kind = cast(TrapKind) morrow_trap_kind_get(raw);
    info.message = copyCStr(morrow_trap_message(raw));
    info.json = copyCStr(morrow_trap_json(raw));
    info.stats = Stats.fromC(morrow_trap_stats(raw));
    return info;
}

private string statusName(Status s) @nogc nothrow {
    final switch (s) {
        case Status.ok: return "ok";
        case Status.invalidArg: return "invalid argument";
        case Status.compile: return "compile error";
        case Status.link: return "link error";
        case Status.trap: return "trap";
        case Status.type: return "type mismatch";
        case Status.notFound: return "not found";
        case Status.reentrant: return "re-entrant VM call";
        case Status.badBytecode: return "bad bytecode";
        case Status.utf8: return "invalid UTF-8";
        case Status.nonFinite: return "non-finite float";
        case Status.badState: return "bad state";
        case Status.checkpoint: return "invalid checkpoint";
        case Status.internal: return "internal error";
    }
}

private void check(morrow_status raw, string context, string file = __FILE__, size_t line = __LINE__) {
    if (raw == morrow_status.MORROW_OK) {
        return;
    }
    auto s = cast(Status) raw;
    throw new MorrowException(s, context ~ ": " ~ statusName(s), file, line);
}

/// Key of a Morrow Map entry (either `Int` or `String`).
struct MapKey {
    bool isString;
    long intKey;
    string strKey;
}

/// One entry in a Morrow Map, returned in deterministic sorted key order.
struct MapEntry {
    MapKey key;
    ValueRef value;
}

/// Borrowed, read-only view of a value. Never freed by the holder.
struct ValueRef {
    package const(morrow_value)* handle;

    bool valid() const @nogc nothrow {
        return handle !is null;
    }

    ValueKind kind() const @nogc nothrow {
        return cast(ValueKind) morrow_value_kind_get(handle);
    }

    bool asBool() const {
        bool out_;
        check(morrow_value_as_bool(handle, &out_), "asBool");
        return out_;
    }

    long asInt() const {
        long out_;
        check(morrow_value_as_int(handle, &out_), "asInt");
        return out_;
    }

    double asFloat() const {
        double out_;
        check(morrow_value_as_float(handle, &out_), "asFloat");
        return out_;
    }

    /// Returns an owned copy of the UTF-8 string value.
    string asStr() const {
        morrow_str out_;
        check(morrow_value_as_str(handle, &out_), "asStr");
        return copyCStr(out_);
    }

    /// Number of list elements, map entries, record/variant fields, or string bytes.
    size_t length() const @nogc nothrow {
        return morrow_value_len(handle);
    }

    /// List element at `index`, or invalid `ValueRef` if out of range.
    ValueRef at(size_t index) const @nogc nothrow {
        return ValueRef(morrow_value_list_get(handle, index));
    }

    /// Record or variant field at `index`, or invalid `ValueRef` if out of range.
    ValueRef field(size_t index) const @nogc nothrow {
        return ValueRef(morrow_value_field_get(handle, index));
    }

    /// Sorted map entry at `index`.
    MapEntry mapEntry(size_t index) const {
        morrow_value_kind keyKind;
        long intKey;
        morrow_str strKey;
        const(morrow_value)* val;
        check(morrow_value_map_entry(handle, index, &keyKind, &intKey, &strKey, &val), "mapEntry");
        MapKey key;
        if (keyKind == morrow_value_kind.MORROW_VAL_STRING) {
            key.isString = true;
            key.strKey = copyCStr(strKey);
        } else {
            key.isString = false;
            key.intKey = intKey;
        }
        return MapEntry(key, ValueRef(val));
    }

    string typeName() const {
        morrow_str out_;
        check(morrow_value_type_name(handle, &out_), "typeName");
        return copyCStr(out_);
    }

    string variantName() const {
        morrow_str out_;
        check(morrow_value_variant_name(handle, &out_), "variantName");
        return copyCStr(out_);
    }

    /// Canonical printable representation, such as `Point(1, 0.5)`.
    string formatCanonical() const {
        morrow_buffer* buf;
        check(morrow_value_format_canonical(handle, &buf), "formatCanonical");
        return takeBufferString(buf);
    }

    /// Deep-copies this borrowed value into an owned `Value`.
    Value clone() const {
        final switch (kind()) {
            case ValueKind.unit:
                return Value.unit();
            case ValueKind.boolean:
                return Value.boolean(asBool());
            case ValueKind.integer:
                return Value.integer(asInt());
            case ValueKind.floating:
                return Value.floating(asFloat());
            case ValueKind.string_:
                return Value.stringVal(asStr());
            case ValueKind.list: {
                auto outList = Value.list();
                foreach (i; 0 .. length()) {
                    auto elem = at(i);
                    if (!elem.valid) {
                        throw new MorrowException(Status.internal, "clone: missing list element");
                    }
                    outList.push(elem.clone());
                }
                return move(outList);
            }
            case ValueKind.map: {
                auto outMap = Value.map();
                foreach (i; 0 .. length()) {
                    auto e = mapEntry(i);
                    if (e.key.isString) {
                        outMap.insert(e.key.strKey, e.value.clone());
                    } else {
                        outMap.insert(e.key.intKey, e.value.clone());
                    }
                }
                return move(outMap);
            }
            case ValueKind.record: {
                auto n = length();
                Value[] fields;
                fields.length = n;
                foreach (i; 0 .. n) {
                    auto f = field(i);
                    if (!f.valid) {
                        throw new MorrowException(Status.internal, "clone: missing record field");
                    }
                    fields[i] = f.clone();
                }
                return Value.record(typeName(), fields);
            }
            case ValueKind.variant: {
                auto n = length();
                Value[] fields;
                fields.length = n;
                foreach (i; 0 .. n) {
                    auto f = field(i);
                    if (!f.valid) {
                        throw new MorrowException(Status.internal, "clone: missing variant field");
                    }
                    fields[i] = f.clone();
                }
                return Value.variant(typeName(), variantName(), fields);
            }
        }
    }
}

/// Owned host value tree with deterministic RAII cleanup.
struct Value {
    package morrow_value* handle;

    @disable this(this);

    ~this() @nogc nothrow {
        if (handle !is null) {
            morrow_value_free(handle);
            handle = null;
        }
    }

    package static Value wrap(morrow_value* ptr) {
        if (ptr is null) {
            throw new MorrowException(Status.internal, "null value handle");
        }
        Value v;
        v.handle = ptr;
        return v;
    }

    bool valid() const @nogc nothrow {
        return handle !is null;
    }

    ValueRef view() const @nogc nothrow {
        return ValueRef(handle);
    }

    /// Transfers ownership of the raw C pointer out of this wrapper.
    package morrow_value* release() @nogc nothrow {
        auto ptr = handle;
        handle = null;
        return ptr;
    }

    static Value unit() {
        return wrap(morrow_value_unit());
    }

    static Value boolean(bool b) {
        return wrap(morrow_value_bool(b));
    }

    static Value integer(long n) {
        return wrap(morrow_value_int(n));
    }

    static Value floating(double f) {
        morrow_value* out_;
        check(morrow_value_float(f, &out_), "floating");
        return wrap(out_);
    }

    static Value stringVal(const(char)[] s) {
        morrow_value* out_;
        check(morrow_value_string(toCStr(s), &out_), "stringVal");
        return wrap(out_);
    }

    static Value list() {
        return wrap(morrow_value_list_new());
    }

    static Value map() {
        return wrap(morrow_value_map_new());
    }

    /// Creates a record value. Consumes all handles in `fields`, even on failure.
    static Value record(const(char)[] typeName, Value[] fields) {
        morrow_value*[] ptrs;
        ptrs.length = fields.length;
        foreach (i, ref f; fields) {
            ptrs[i] = f.release();
        }
        morrow_value* out_;
        check(
            morrow_value_record_new(
                toCStr(typeName),
                ptrs.length == 0 ? null : ptrs.ptr,
                ptrs.length,
                &out_
            ),
            "record"
        );
        return wrap(out_);
    }

    /// Creates a variant value. Consumes all handles in `fields`, even on failure.
    static Value variant(const(char)[] typeName, const(char)[] variantName, Value[] fields = null) {
        morrow_value*[] ptrs;
        ptrs.length = fields.length;
        foreach (i, ref f; fields) {
            ptrs[i] = f.release();
        }
        morrow_value* out_;
        check(
            morrow_value_variant_new(
                toCStr(typeName),
                toCStr(variantName),
                ptrs.length == 0 ? null : ptrs.ptr,
                ptrs.length,
                &out_
            ),
            "variant"
        );
        return wrap(out_);
    }

    static Value some(Value inner) {
        Value[1] fields;
        fields[0] = move(inner);
        return variant("Option", "Some", fields[]);
    }

    static Value none() {
        return variant("Option", "None");
    }

    static Value ok(Value inner) {
        Value[1] fields;
        fields[0] = move(inner);
        return variant("Result", "Ok", fields[]);
    }

    static Value err(Value inner) {
        Value[1] fields;
        fields[0] = move(inner);
        return variant("Result", "Err", fields[]);
    }

    /// Appends `elem` to a list. Consumes `elem` even on failure.
    void push(Value elem) {
        auto raw = elem.release();
        check(morrow_value_list_push(handle, raw), "push");
    }

    /// Inserts an `Int`-keyed entry into a map. Consumes `val` even on failure.
    void insert(long key, Value val) {
        auto raw = val.release();
        check(morrow_value_map_insert_int(handle, key, raw), "insert");
    }

    /// Inserts a `String`-keyed entry into a map. Consumes `val` even on failure.
    void insert(const(char)[] key, Value val) {
        auto raw = val.release();
        check(morrow_value_map_insert_str(handle, toCStr(key), raw), "insert");
    }
}

/// Immutable compiled Morrow program.
struct Program {
    package morrow_program* handle;

    @disable this(this);

    ~this() @nogc nothrow {
        if (handle !is null) {
            morrow_program_free(handle);
            handle = null;
        }
    }

    package static Program wrap(morrow_program* ptr) {
        if (ptr is null) {
            throw new MorrowException(Status.internal, "null program handle");
        }
        Program p;
        p.handle = ptr;
        return p;
    }

    /// Decodes and validates an `.mrb` bytecode image.
    static Program load(const(ubyte)[] image) {
        morrow_program* out_;
        check(
            morrow_program_load(image.length == 0 ? null : image.ptr, image.length, &out_),
            "Program.load"
        );
        return wrap(out_);
    }

    /// Serializes the program into an `.mrb` bytecode image.
    ubyte[] encode() const {
        morrow_buffer* buf;
        check(morrow_program_encode(handle, &buf), "Program.encode");
        return takeBufferBytes(buf);
    }

    ulong logicalSize() const @nogc nothrow {
        return morrow_program_logical_size(handle);
    }

    /// Canonical JSON manifest of exports, externs, types, and bytecode SHA-256.
    string schemaJson() const {
        morrow_buffer* buf;
        check(morrow_program_schema_json(handle, &buf), "Program.schemaJson");
        return takeBufferString(buf);
    }

    /// Sorted JSON array of qualified extern names reachable from `exportName`.
    string exportReachesJson(const(char)[] exportName) const {
        morrow_buffer* buf;
        check(morrow_program_reaches_json(handle, toCStr(exportName), &buf), "Program.exportReachesJson");
        return takeBufferString(buf);
    }

    /// Replays a recorded JSON transcript offline against this program.
    string replayJson(const(char)[] transcriptJson) const {
        morrow_buffer* buf;
        auto status = morrow_replay_json(handle, toCStr(transcriptJson), &buf);
        if (status != morrow_status.MORROW_OK) {
            auto detail = copyCStr(morrow_last_error());
            auto s = cast(Status) status;
            if (detail.length > 0) {
                throw new MorrowException(s, detail);
            }
            throw new MorrowException(s, "Program.replayJson: " ~ statusName(s));
        }
        return takeBufferString(buf);
    }
}

/// Set of named in-memory Morrow source modules.
struct SourceSet {
    package morrow_sources* handle;

    @disable this(this);

    ~this() @nogc nothrow {
        if (handle !is null) {
            morrow_sources_free(handle);
            handle = null;
        }
    }

    static SourceSet create() {
        auto ptr = morrow_sources_new();
        if (ptr is null) {
            throw new MorrowException(Status.internal, "morrow_sources_new returned null");
        }
        SourceSet s;
        s.handle = ptr;
        return s;
    }

    void add(const(char)[] name, const(char)[] text) {
        check(morrow_sources_add(handle, toCStr(name), toCStr(text)), "SourceSet.add");
    }

    /// Compiles starting at `rootModule`. Throws `MorrowException` with diagnostics JSON on failure.
    Program compile(const(char)[] rootModule) const {
        morrow_program* prog;
        morrow_diagnostics* diags;
        auto status = morrow_compile(handle, toCStr(rootModule), &prog, &diags);
        if (status == morrow_status.MORROW_OK) {
            morrow_diagnostics_free(diags);
            return Program.wrap(prog);
        }
        if (diags !is null) {
            scope (exit) morrow_diagnostics_free(diags);
            auto json = copyCStr(morrow_diagnostics_json(diags));
            throw MorrowException.compileError(json);
        }
        check(status, "SourceSet.compile");
        assert(0);
    }
}

/// D delegate type for host functions bound via deferred execution (no C callbacks).
alias HostFn = Value delegate(const(ValueRef)[] args);

/// Program linked against host function declarations.
struct Instance {
    package morrow_instance* handle;
    package HostFn[string] hosts;

    @disable this(this);

    ~this() @nogc nothrow {
        if (handle !is null) {
            morrow_instance_free(handle);
            handle = null;
        }
    }
}

/// Registry of deferred host externs and optional D delegates.
struct Linker {
    package morrow_linker* handle;
    private HostFn[string] hosts;

    @disable this(this);

    ~this() @nogc nothrow {
        if (handle !is null) {
            morrow_linker_free(handle);
            handle = null;
        }
    }

    static Linker create() {
        auto ptr = morrow_linker_new();
        if (ptr is null) {
            throw new MorrowException(Status.internal, "morrow_linker_new returned null");
        }
        Linker l;
        l.handle = ptr;
        return l;
    }

    /// Declares `qualifiedName` deferred so stepped runs stop with `StepKind.hostCall`.
    void deferExtern(const(char)[] qualifiedName) {
        check(morrow_linker_defer(handle, toCStr(qualifiedName)), "Linker.deferExtern");
    }

    /// Binds a D delegate to `qualifiedName` using deferred dispatch (zero C callback pointers).
    void bind(const(char)[] qualifiedName, HostFn fn) {
        if (fn is null) {
            throw new MorrowException(Status.invalidArg, "Linker.bind: null delegate");
        }
        deferExtern(qualifiedName);
        hosts[qualifiedName.idup] = fn;
    }

    /// Links `program` and snapshots bound host delegates into an `Instance`.
    Instance instantiate(ref const Program program) const {
        morrow_instance* out_;
        check(morrow_linker_instantiate(handle, program.handle, &out_), "Linker.instantiate");
        if (out_ is null) {
            throw new MorrowException(Status.internal, "morrow_linker_instantiate returned null");
        }
        Instance inst;
        inst.handle = out_;
        foreach (k, v; hosts) {
            inst.hosts[k] = v;
        }
        return inst;
    }
}

/// Owned snapshot of a pending deferred host call.
struct PendingCall {
    string name;
    Value[] args;

    ValueRef[] argRefs() const {
        ValueRef[] refs;
        refs.length = args.length;
        foreach (i, ref a; args) {
            refs[i] = a.view();
        }
        return refs;
    }
}

/// Result of one `Vm.resume` step.
struct StepResult {
    StepKind kind;
    Value value;
    Stats stats;
    PendingCall hostCall;
}

/// Result of a completed `Vm.call`.
struct CallOutcome {
    Value value;
    Stats stats;
}

/// Reusable virtual machine supporting stepped runs and flight recording.
struct Vm {
    package morrow_vm* handle;

    @disable this(this);

    ~this() @nogc nothrow {
        if (handle !is null) {
            morrow_vm_free(handle);
            handle = null;
        }
    }

    static Vm create() {
        auto ptr = morrow_vm_new();
        if (ptr is null) {
            throw new MorrowException(Status.internal, "morrow_vm_new returned null");
        }
        Vm vm;
        vm.handle = ptr;
        return vm;
    }

    /// Enables or disables flight recording for subsequent runs on this VM.
    void setRecording(bool enabled) {
        check(morrow_vm_set_recording(handle, enabled), "Vm.setRecording");
    }

    /// Takes the most recent completed transcript JSON, or throws `Status.notFound`.
    string takeTranscriptJson() {
        morrow_buffer* buf;
        check(morrow_vm_take_transcript_json(handle, &buf), "Vm.takeTranscriptJson");
        return takeBufferString(buf);
    }

    /// Begins a stepped run of `exportName` without executing any instructions.
    void start(
        ref const Instance instance,
        const(char)[] exportName,
        const(ValueRef)[] args = null,
        const(Limits)* limits = null
    ) {
        const(morrow_value)*[] ptrs;
        ptrs.length = args.length;
        foreach (i, a; args) {
            ptrs[i] = a.handle;
        }
        morrow_limits cLimits;
        const(morrow_limits)* limitsPtr = null;
        if (limits !is null) {
            cLimits = limits.toC();
            limitsPtr = &cLimits;
        }
        morrow_trap* trap;
        auto status = morrow_vm_start(
            handle,
            instance.handle,
            toCStr(exportName),
            ptrs.length == 0 ? null : ptrs.ptr,
            ptrs.length,
            limitsPtr,
            &trap
        );
        if (status == morrow_status.MORROW_ERR_TRAP && trap !is null) {
            throw MorrowException.trapError(takeTrap(trap));
        }
        check(status, "Vm.start");
    }

    /// Advances the active run until done, yielded, deferred host call, or trap.
    StepResult resume(ulong sliceFuel = ulong.max) {
        morrow_step_kind kind;
        morrow_value* result;
        morrow_trap* trap;
        morrow_stats stats;
        auto status = morrow_vm_resume(handle, sliceFuel, &kind, &result, &trap, &stats);
        if (status == morrow_status.MORROW_ERR_TRAP && trap !is null) {
            throw MorrowException.trapError(takeTrap(trap));
        }
        check(status, "Vm.resume");

        StepResult step;
        step.kind = cast(StepKind) kind;
        final switch (step.kind) {
            case StepKind.done:
                step.value = Value.wrap(result);
                step.stats = Stats.fromC(stats);
                return step;
            case StepKind.yielded:
                return step;
            case StepKind.hostCall:
                step.hostCall = pendingCall();
                return step;
        }
    }

    /// Copies the currently pending deferred host call out of the VM.
    PendingCall pendingCall() const {
        morrow_str name;
        const(morrow_value*)* rawArgs;
        size_t argc;
        check(morrow_vm_pending_call(handle, &name, &rawArgs, &argc), "Vm.pendingCall");
        PendingCall call;
        call.name = copyCStr(name);
        call.args.length = argc;
        foreach (i; 0 .. argc) {
            call.args[i] = ValueRef(rawArgs[i]).clone();
        }
        return call;
    }

    /// Answers a pending host call. Consumes `reply` even on failure.
    /// Returns `Status.ok` or `Status.trap` (the next `resume` throws the trap).
    Status provide(Value reply, ulong hostFuel = 0) {
        auto raw = reply.release();
        auto status = morrow_vm_provide(handle, raw, hostFuel);
        if (status == morrow_status.MORROW_OK || status == morrow_status.MORROW_ERR_TRAP) {
            return cast(Status) status;
        }
        check(status, "Vm.provide");
        return Status.ok;
    }

    /// Fails the pending host call with a `HostError` trap reported on the next `resume`.
    Status provideError(const(char)[] message) {
        auto status = morrow_vm_provide_error(handle, toCStr(message));
        if (status == morrow_status.MORROW_OK || status == morrow_status.MORROW_ERR_TRAP) {
            return cast(Status) status;
        }
        check(status, "Vm.provideError");
        return Status.trap;
    }

    /// Abandons the active run, if any.
    void cancel() @nogc nothrow {
        morrow_vm_cancel(handle);
    }

    /// Runs `exportName` to completion, dispatching deferred calls to delegates bound on `instance`.
    CallOutcome call(
        ref const Instance instance,
        const(char)[] exportName,
        const(ValueRef)[] args = null,
        const(Limits)* limits = null,
        ulong sliceFuel = ulong.max
    ) {
        start(instance, exportName, args, limits);
        while (true) {
            StepResult step;
            try {
                step = resume(sliceFuel);
            } catch (Exception ex) {
                cancel();
                throw ex;
            }
            final switch (step.kind) {
                case StepKind.done:
                    return CallOutcome(move(step.value), step.stats);
                case StepKind.yielded:
                    continue;
                case StepKind.hostCall: {
                    auto fnPtr = step.hostCall.name in instance.hosts;
                    if (fnPtr is null) {
                        provideError("no host function bound for " ~ step.hostCall.name);
                        continue;
                    }
                    try {
                        auto refs = step.hostCall.argRefs();
                        auto reply = (*fnPtr)(refs);
                        provide(move(reply), 0);
                    } catch (HostCallException ex) {
                        provideError(ex.msg);
                    } catch (Exception ex) {
                        cancel();
                        throw ex;
                    }
                    break;
                }
            }
        }
    }
}
