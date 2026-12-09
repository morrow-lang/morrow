/**
 * Low-level extern(C) bindings for the Morrow v0.2 C99 ABI (`c/include/morrow.h`).
 *
 * Every enum value, struct layout, opaque handle, and function signature
 * matches ABI version 1 one-to-one.
 */
module morrow.c;

import core.stdc.stdint;
import core.stdc.stddef;

extern (C) @nogc nothrow:

enum uint MORROW_ABI_VERSION = 1u;

enum morrow_status : int {
    MORROW_OK = 0,
    MORROW_ERR_INVALID_ARG = 1,
    MORROW_ERR_COMPILE = 2,
    MORROW_ERR_LINK = 3,
    MORROW_ERR_TRAP = 4,
    MORROW_ERR_TYPE = 5,
    MORROW_ERR_NOT_FOUND = 6,
    MORROW_ERR_REENTRANT = 7,
    MORROW_ERR_BAD_BYTECODE = 8,
    MORROW_ERR_UTF8 = 9,
    MORROW_ERR_NON_FINITE = 10,
    MORROW_ERR_BAD_STATE = 11,
    MORROW_ERR_CHECKPOINT = 12,
    MORROW_ERR_INTERNAL = 255,
}

enum morrow_trap_kind : int {
    MORROW_TRAP_NONE = 0,
    MORROW_TRAP_OUT_OF_FUEL = 1,
    MORROW_TRAP_OUT_OF_MEMORY = 2,
    MORROW_TRAP_CALL_DEPTH_EXCEEDED = 3,
    MORROW_TRAP_INTEGER_OVERFLOW = 4,
    MORROW_TRAP_DIVISION_BY_ZERO = 5,
    MORROW_TRAP_FLOAT_NOT_FINITE = 6,
    MORROW_TRAP_INDEX_OUT_OF_BOUNDS = 7,
    MORROW_TRAP_KEY_NOT_FOUND = 8,
    MORROW_TRAP_HOST_ERROR = 9,
    MORROW_TRAP_HOST_TYPE_MISMATCH = 10,
    MORROW_TRAP_BAD_BYTECODE = 11,
    MORROW_TRAP_ASSERTION_FAILED = 12,
}

enum morrow_step_kind : int {
    MORROW_STEP_DONE = 0,
    MORROW_STEP_YIELDED = 1,
    MORROW_STEP_HOST_CALL = 2,
}

enum morrow_value_kind : int {
    MORROW_VAL_UNIT = 0,
    MORROW_VAL_BOOL = 1,
    MORROW_VAL_INT = 2,
    MORROW_VAL_FLOAT = 3,
    MORROW_VAL_STRING = 4,
    MORROW_VAL_LIST = 5,
    MORROW_VAL_MAP = 6,
    MORROW_VAL_RECORD = 7,
    MORROW_VAL_VARIANT = 8,
}

struct morrow_str {
    const(char)* ptr;
    size_t len;
}

struct morrow_bytes {
    const(ubyte)* ptr;
    size_t len;
}

struct morrow_limits {
    ulong fuel;
    ulong memory_bytes;
    uint call_depth;
}

struct morrow_stats {
    ulong fuel_used;
    ulong mem_peak;
}

struct morrow_sources;
struct morrow_program;
struct morrow_diagnostics;
struct morrow_linker;
struct morrow_instance;
struct morrow_vm;
struct morrow_value;
struct morrow_trap;
struct morrow_call;
struct morrow_buffer;

/* ABI version */
uint morrow_abi_version();

/* Owned byte buffer returned by serialization helpers */
morrow_bytes morrow_buffer_bytes(const(morrow_buffer)* buf);
void morrow_buffer_free(morrow_buffer* buf);

/* Source set & compilation */
morrow_sources* morrow_sources_new();
morrow_status morrow_sources_add(morrow_sources* sources, morrow_str name, morrow_str text);
void morrow_sources_free(morrow_sources* sources);

morrow_status morrow_compile(
    const(morrow_sources)* sources,
    morrow_str root_module,
    morrow_program** out_program,
    morrow_diagnostics** out_diags
);

morrow_status morrow_program_load(
    const(ubyte)* bytes,
    size_t len,
    morrow_program** out_program
);
morrow_status morrow_program_encode(
    const(morrow_program)* program,
    morrow_buffer** out_buf
);
ulong morrow_program_logical_size(const(morrow_program)* program);
morrow_status morrow_program_schema_json(
    const(morrow_program)* program,
    morrow_buffer** out_buf
);
morrow_status morrow_program_reaches_json(
    const(morrow_program)* program,
    morrow_str export_name,
    morrow_buffer** out_buf
);
morrow_status morrow_replay_json(
    const(morrow_program)* program,
    morrow_str transcript_json,
    morrow_buffer** out_report_json
);
morrow_str morrow_last_error();
void morrow_program_free(morrow_program* program);

/* Diagnostics */
size_t morrow_diagnostics_count(const(morrow_diagnostics)* diags);
morrow_str morrow_diagnostics_json(const(morrow_diagnostics)* diags);
void morrow_diagnostics_free(morrow_diagnostics* diags);

/* Host callbacks & linking */
alias morrow_host_fn = morrow_status function(
    void* userdata,
    morrow_call* call,
    const(morrow_value*)* args,
    size_t argc,
    morrow_value** out_result
);
alias morrow_drop_fn = void function(void* userdata);

morrow_status morrow_call_charge_fuel(morrow_call* call, ulong amount);
void morrow_call_set_error(morrow_call* call, morrow_str message);

morrow_linker* morrow_linker_new();
morrow_status morrow_linker_bind(
    morrow_linker* linker,
    morrow_str qualified_name,
    morrow_host_fn fn,
    void* userdata,
    morrow_drop_fn drop_userdata
);
morrow_status morrow_linker_defer(
    morrow_linker* linker,
    morrow_str qualified_name
);
morrow_status morrow_linker_instantiate(
    const(morrow_linker)* linker,
    const(morrow_program)* program,
    morrow_instance** out_instance
);
void morrow_linker_free(morrow_linker* linker);
void morrow_instance_free(morrow_instance* instance);

/* Virtual machine execution */
morrow_vm* morrow_vm_new();
morrow_status morrow_vm_set_recording(morrow_vm* vm, bool enabled);
morrow_status morrow_vm_take_transcript_json(morrow_vm* vm, morrow_buffer** out_json);
morrow_status morrow_vm_call(
    morrow_vm* vm,
    const(morrow_instance)* instance,
    morrow_str export_name,
    const(morrow_value*)* args,
    size_t argc,
    const(morrow_limits)* limits,
    morrow_value** out_result,
    morrow_trap** out_trap,
    morrow_stats* out_stats
);
morrow_status morrow_vm_start(
    morrow_vm* vm,
    const(morrow_instance)* instance,
    morrow_str export_name,
    const(morrow_value*)* args,
    size_t argc,
    const(morrow_limits)* limits,
    morrow_trap** out_trap
);
morrow_status morrow_vm_resume(
    morrow_vm* vm,
    ulong slice_fuel,
    morrow_step_kind* out_kind,
    morrow_value** out_result,
    morrow_trap** out_trap,
    morrow_stats* out_stats
);
morrow_status morrow_vm_pending_call(
    const(morrow_vm)* vm,
    morrow_str* out_name,
    const(morrow_value*)** out_args,
    size_t* out_argc
);
morrow_status morrow_vm_provide(
    morrow_vm* vm,
    morrow_value* reply,
    ulong host_fuel
);
morrow_status morrow_vm_provide_error(
    morrow_vm* vm,
    morrow_str message
);
void morrow_vm_cancel(morrow_vm* vm);
void morrow_vm_free(morrow_vm* vm);

/* Trap inspection */
morrow_trap_kind morrow_trap_kind_get(const(morrow_trap)* trap);
morrow_str morrow_trap_message(const(morrow_trap)* trap);
morrow_str morrow_trap_json(const(morrow_trap)* trap);
morrow_stats morrow_trap_stats(const(morrow_trap)* trap);
void morrow_trap_free(morrow_trap* trap);

/* Values (owned trees on host side) */
morrow_value* morrow_value_unit();
morrow_value* morrow_value_bool(bool v);
morrow_value* morrow_value_int(long v);
morrow_status morrow_value_float(double v, morrow_value** out_val);
morrow_status morrow_value_string(morrow_str s, morrow_value** out_val);

morrow_value* morrow_value_list_new();
morrow_status morrow_value_list_push(morrow_value* list, morrow_value* elem);

morrow_value* morrow_value_map_new();
morrow_status morrow_value_map_insert_int(morrow_value* map, long key, morrow_value* val);
morrow_status morrow_value_map_insert_str(morrow_value* map, morrow_str key, morrow_value* val);

morrow_status morrow_value_record_new(
    morrow_str type_name,
    morrow_value** fields,
    size_t field_count,
    morrow_value** out_val
);

morrow_status morrow_value_variant_new(
    morrow_str type_name,
    morrow_str variant_name,
    morrow_value** fields,
    size_t field_count,
    morrow_value** out_val
);

/* Value inspection (borrowed views) */
morrow_value_kind morrow_value_kind_get(const(morrow_value)* val);
morrow_status morrow_value_as_bool(const(morrow_value)* val, bool* out_);
morrow_status morrow_value_as_int(const(morrow_value)* val, long* out_);
morrow_status morrow_value_as_float(const(morrow_value)* val, double* out_);
morrow_status morrow_value_as_str(const(morrow_value)* val, morrow_str* out_);
size_t morrow_value_len(const(morrow_value)* val);
const(morrow_value)* morrow_value_list_get(const(morrow_value)* val, size_t index);
const(morrow_value)* morrow_value_field_get(const(morrow_value)* val, size_t index);
morrow_status morrow_value_map_entry(
    const(morrow_value)* val,
    size_t index,
    morrow_value_kind* out_key_kind,
    long* out_int_key,
    morrow_str* out_str_key,
    const(morrow_value)** out_value
);
morrow_status morrow_value_type_name(const(morrow_value)* val, morrow_str* out_);
morrow_status morrow_value_variant_name(const(morrow_value)* val, morrow_str* out_);
morrow_status morrow_value_format_canonical(const(morrow_value)* val, morrow_buffer** out_buf);
void morrow_value_free(morrow_value* val);
