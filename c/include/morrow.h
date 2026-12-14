/*
 * Morrow v0.2 C99 ABI
 *
 * Single source of truth for C, C++, Zig, Go, Python, and Swift host integrations.
 * All handles are opaque pointers with matching _free functions (NULL is a no-op).
 * Strings are UTF-8 byte slices (not NUL-terminated); borrowed views remain valid
 * until their owning handle is freed or mutated.
 */

#ifndef MORROW_H
#define MORROW_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MORROW_ABI_VERSION 1u

typedef enum morrow_status {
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
    MORROW_ERR_CONFIG = 13,
    MORROW_ERR_INTERNAL = 255
} morrow_status;

typedef enum morrow_trap_kind {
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
    MORROW_TRAP_ASSERTION_FAILED = 12
} morrow_trap_kind;

typedef enum morrow_step_kind {
    MORROW_STEP_DONE = 0,
    MORROW_STEP_YIELDED = 1,
    MORROW_STEP_HOST_CALL = 2
} morrow_step_kind;

typedef enum morrow_value_kind {
    MORROW_VAL_UNIT = 0,
    MORROW_VAL_BOOL = 1,
    MORROW_VAL_INT = 2,
    MORROW_VAL_FLOAT = 3,
    MORROW_VAL_STRING = 4,
    MORROW_VAL_LIST = 5,
    MORROW_VAL_MAP = 6,
    MORROW_VAL_RECORD = 7,
    MORROW_VAL_VARIANT = 8
} morrow_value_kind;

typedef struct morrow_str {
    const char *ptr;
    size_t len;
} morrow_str;

typedef struct morrow_bytes {
    const uint8_t *ptr;
    size_t len;
} morrow_bytes;

typedef struct morrow_limits {
    uint64_t fuel;
    uint64_t memory_bytes;
    uint32_t call_depth;
} morrow_limits;

typedef struct morrow_stats {
    uint64_t fuel_used;
    uint64_t mem_peak;
} morrow_stats;

typedef struct morrow_sources morrow_sources;
typedef struct morrow_program morrow_program;
typedef struct morrow_diagnostics morrow_diagnostics;
typedef struct morrow_linker morrow_linker;
typedef struct morrow_instance morrow_instance;
typedef struct morrow_vm morrow_vm;
typedef struct morrow_value morrow_value;
typedef struct morrow_trap morrow_trap;
typedef struct morrow_call morrow_call;
typedef struct morrow_buffer morrow_buffer;

/* ABI version */
uint32_t morrow_abi_version(void);
/* Always available in builds with this header. Returns 1 with the config feature, else 0. */
uint32_t morrow_config_supported(void);

/* Owned byte buffer returned by serialization helpers */
morrow_bytes morrow_buffer_bytes(const morrow_buffer *buf);
void morrow_buffer_free(morrow_buffer *buf);

/* Source set & compilation */
morrow_sources *morrow_sources_new(void);
morrow_status morrow_sources_add(morrow_sources *sources, morrow_str name, morrow_str text);
void morrow_sources_free(morrow_sources *sources);

morrow_status morrow_compile(
    const morrow_sources *sources,
    morrow_str root_module,
    morrow_program **out_program,
    morrow_diagnostics **out_diags
);

morrow_status morrow_program_load(
    const uint8_t *bytes,
    size_t len,
    morrow_program **out_program
);
morrow_status morrow_program_encode(
    const morrow_program *program,
    morrow_buffer **out_buf
);
uint64_t morrow_program_logical_size(const morrow_program *program);
morrow_status morrow_program_schema_json(
    const morrow_program *program,
    morrow_buffer **out_buf
);
morrow_status morrow_program_reaches_json(
    const morrow_program *program,
    morrow_str export_name,
    morrow_buffer **out_buf
);
/* Static capability diff of two programs, compared by qualified names. Always returns
 * MORROW_OK for valid handles, whether or not the programs differ; the caller owns
 * *out_json:
 *   {"schema_version":1,"widened":bool,"changed":bool,
 *    "old_program_sha256":"<hex>","new_program_sha256":"<hex>","export":null,
 *    "added_exports":["name",..],"removed_exports":[..],
 *    "added_edges":[{"export":"main","extern":"host.read"},..],"removed_edges":[..],
 *    "signature_changes":[{"extern":"host.read","old":"<sig>","new":"<sig>"},..],
 *    "note":"static upper bound: .."}
 * "widened" is true when an (export, extern) edge was added (a new export adds all of
 * its edges) or a reachable extern's canonical structural signature changed. "changed"
 * is true for any difference. Reachability is a static upper bound. */
morrow_status morrow_program_reach_diff_json(
    const morrow_program *old_program,
    const morrow_program *new_program,
    morrow_buffer **out_json
);
/* Check a program against a canonical contract (from `morrow bindgen --lang contract`):
 * every contract export present with a structurally equal signature, every
 * non-optional `pub const` present with the right type, and every extern the program
 * imports (within the contract's "interface" module, or all externs when it is null)
 * declared by the contract with a structurally equal signature. A plugin may import a
 * subset of the contract's externs.
 * contract_json points to contract_len UTF-8 bytes (NULL allowed when contract_len is 0).
 * Returns MORROW_OK with *out_errors_json set to {"ok":true,"errors":[]} or
 * {"ok":false,"errors":["<message>",..]}; a malformed or tampered contract (a
 * "contract_sha256" that does not match) is one error starting with "invalid contract:".
 * Returns MORROW_ERR_UTF8 for invalid UTF-8 and MORROW_ERR_INVALID_ARG for NULL
 * handles or outputs, leaving *out_errors_json NULL. The caller owns *out_errors_json. */
morrow_status morrow_program_verify_contract_report_json(
    const morrow_program *program,
    const char *contract_json,
    size_t contract_len,
    morrow_buffer **out_errors_json
);
/* Replay offline with recorded host replies. Invalid JSON or transcript versions return
 * MORROW_ERR_INVALID_ARG. Divergence returns MORROW_ERR_BAD_STATE. On success, the
 * caller owns *out_report_json. On failure it is NULL. */
morrow_status morrow_replay_json(
    const morrow_program *program,
    morrow_str transcript_json,
    morrow_buffer **out_report_json
);
/* Check the program against a contract manifest generated by `morrow bindgen`
 * (CONTRACT_JSON). Returns MORROW_ERR_LINK when an export, an interface extern, or a public
 * constant does not match, and MORROW_ERR_INVALID_ARG for a malformed manifest. On failure
 * morrow_last_error() describes the first violation. */
morrow_status morrow_program_verify_contract_json(
    const morrow_program *program,
    morrow_str contract_json
);
/* Borrow the current thread's error message from the recorder, replay, checkpoint, or contract API.
 * The view is empty after success and expires on the next such call on this thread. */
morrow_str morrow_last_error(void);
void morrow_program_free(morrow_program *program);

/* Diagnostics */
size_t morrow_diagnostics_count(const morrow_diagnostics *diags);
morrow_str morrow_diagnostics_json(const morrow_diagnostics *diags);
void morrow_diagnostics_free(morrow_diagnostics *diags);

/* Host callbacks & linking */
typedef morrow_status (*morrow_host_fn)(
    void *userdata,
    morrow_call *call,
    const morrow_value *const *args,
    size_t argc,
    morrow_value **out_result
);

typedef void (*morrow_drop_fn)(void *userdata);

morrow_status morrow_call_charge_fuel(morrow_call *call, uint64_t amount);
void morrow_call_set_error(morrow_call *call, morrow_str message);

morrow_linker *morrow_linker_new(void);
morrow_status morrow_linker_bind(
    morrow_linker *linker,
    morrow_str qualified_name,
    morrow_host_fn fn,
    void *userdata,
    morrow_drop_fn drop_userdata
);
morrow_status morrow_linker_defer(
    morrow_linker *linker,
    morrow_str qualified_name
);
morrow_status morrow_linker_instantiate(
    const morrow_linker *linker,
    const morrow_program *program,
    morrow_instance **out_instance
);
void morrow_linker_free(morrow_linker *linker);
void morrow_instance_free(morrow_instance *instance);

/* Virtual machine execution */
morrow_vm *morrow_vm_new(void);
/* Recording is off by default. This setting applies when the next run starts. */
morrow_status morrow_vm_set_recording(morrow_vm *vm, bool enabled);
/* Take the most recent completed recording, including a run that trapped. Cancellation
 * preserves the previous recording. The caller owns *out_json on success.
 * Returns MORROW_ERR_NOT_FOUND when no recording is available. */
morrow_status morrow_vm_take_transcript_json(morrow_vm *vm, morrow_buffer **out_json);
morrow_status morrow_vm_call(
    morrow_vm *vm,
    const morrow_instance *instance,
    morrow_str export_name,
    const morrow_value *const *args,
    size_t argc,
    const morrow_limits *limits,
    morrow_value **out_result,
    morrow_trap **out_trap,
    morrow_stats *out_stats
);
morrow_status morrow_vm_start(
    morrow_vm *vm,
    const morrow_instance *instance,
    morrow_str export_name,
    const morrow_value *const *args,
    size_t argc,
    const morrow_limits *limits,
    morrow_trap **out_trap
);
morrow_status morrow_vm_resume(
    morrow_vm *vm,
    uint64_t slice_fuel,
    morrow_step_kind *out_kind,
    morrow_value **out_result,
    morrow_trap **out_trap,
    morrow_stats *out_stats
);
morrow_status morrow_vm_pending_call(
    const morrow_vm *vm,
    morrow_str *out_name,
    const morrow_value *const **out_args,
    size_t *out_argc
);
morrow_status morrow_vm_provide(
    morrow_vm *vm,
    morrow_value *reply,
    uint64_t host_fuel
);
morrow_status morrow_vm_provide_error(
    morrow_vm *vm,
    morrow_str message
);
void morrow_vm_cancel(morrow_vm *vm);
/* Execution checkpoints (MRCK v1).
 *
 * morrow_vm_snapshot freezes the suspended stepped run (after morrow_vm_start, after
 * MORROW_STEP_YIELDED, or while MORROW_STEP_HOST_CALL is pending) into bytes that are
 * portable across processes, architectures, and WASM. The run is untouched and may continue.
 * The caller owns *out_checkpoint on success. Returns MORROW_ERR_INVALID_ARG when no run is
 * suspended and MORROW_ERR_CHECKPOINT when the run cannot be encoded.
 *
 * morrow_vm_restore thaws a checkpoint of instance's program into an idle vm. The bytes are
 * borrowed only for the call and fully validated first; on any error the vm is unchanged.
 * max_limits are ceilings (NULL for the defaults): checkpoints recording a higher fuel,
 * memory, or call-depth limit are rejected. *out_kind is MORROW_STEP_YIELDED (continue with
 * morrow_vm_resume) or MORROW_STEP_HOST_CALL (morrow_vm_pending_call returns the restored
 * request; answer it with morrow_vm_provide or morrow_vm_provide_error, then resume).
 * Returns MORROW_ERR_REENTRANT when a run is already active and MORROW_ERR_CHECKPOINT for a
 * malformed, foreign-program, or over-limit checkpoint (reason in morrow_last_error).
 *
 * Only VM state travels. Host state (userdata, open files, sockets) and active recordings
 * do not; a restored run is never recorded. Restore enforces memory safety and the limit
 * ceilings but cannot tell a well-formed forgery from a genuine checkpoint, so authenticate
 * checkpoints kept in untrusted storage (for example with an HMAC). */
morrow_status morrow_vm_snapshot(const morrow_vm *vm, morrow_buffer **out_checkpoint);
morrow_status morrow_vm_restore(
    morrow_vm *vm,
    const morrow_instance *instance,
    const uint8_t *bytes,
    size_t len,
    const morrow_limits *max_limits,
    morrow_step_kind *out_kind
);
/* Sealed execution checkpoints (MRSE v1).
 *
 * Wraps unchanged MRCK v1 checkpoint bytes in a versioned, HMAC-SHA256 authenticated outer
 * envelope carrying key_id, workflow_id, and caller-supplied created_at_ms.
 *
 * morrow_checkpoint_seal signs checkpoint_bytes with non-empty key and writes the MRSE v1
 * envelope to *out_sealed (owned by caller).
 *
 * morrow_checkpoint_inspect_sealed parses unauthenticated header metadata so a host can
 * look up the verification key by key_id before opening. Each out-parameter may be NULL;
 * returned morrow_str views borrow directly from sealed_bytes. Do not trust metadata until
 * morrow_checkpoint_open succeeds.
 *
 * morrow_checkpoint_open verifies framing, HMAC-SHA256 tag (constant-time), and optional
 * expected_workflow_id (pass { NULL, 0 } to skip workflow matching; any non-NULL pointer
 * requires an exact match), writing the inner MRCK v1 bytes to *out_checkpoint (owned by
 * caller). Failures report MORROW_ERR_CHECKPOINT (or MORROW_ERR_INVALID_ARG / MORROW_ERR_UTF8)
 * with details in morrow_last_error. */
morrow_status morrow_checkpoint_seal(
    const uint8_t *checkpoint_bytes,
    size_t checkpoint_len,
    const uint8_t *key,
    size_t key_len,
    morrow_str key_id,
    morrow_str workflow_id,
    uint64_t created_at_ms,
    morrow_buffer **out_sealed
);
morrow_status morrow_checkpoint_inspect_sealed(
    const uint8_t *sealed_bytes,
    size_t sealed_len,
    morrow_str *out_key_id,
    morrow_str *out_workflow_id,
    uint64_t *out_created_at_ms
);
morrow_status morrow_checkpoint_open(
    const uint8_t *sealed_bytes,
    size_t sealed_len,
    const uint8_t *key,
    size_t key_len,
    morrow_str expected_workflow_id,
    morrow_buffer **out_checkpoint
);
void morrow_vm_free(morrow_vm *vm);

/* Trap inspection */
morrow_trap_kind morrow_trap_kind_get(const morrow_trap *trap);
morrow_str morrow_trap_message(const morrow_trap *trap);
morrow_str morrow_trap_json(const morrow_trap *trap);
morrow_stats morrow_trap_stats(const morrow_trap *trap);
void morrow_trap_free(morrow_trap *trap);

/* Values (owned trees on host side) */
morrow_value *morrow_value_unit(void);
morrow_value *morrow_value_bool(bool v);
morrow_value *morrow_value_int(int64_t v);
morrow_status morrow_value_float(double v, morrow_value **out_val);
morrow_status morrow_value_string(morrow_str s, morrow_value **out_val);

morrow_value *morrow_value_list_new(void);
morrow_status morrow_value_list_push(morrow_value *list, morrow_value *elem);

morrow_value *morrow_value_map_new(void);
morrow_status morrow_value_map_insert_int(morrow_value *map, int64_t key, morrow_value *val);
morrow_status morrow_value_map_insert_str(morrow_value *map, morrow_str key, morrow_value *val);

morrow_status morrow_value_record_new(
    morrow_str type_name,
    morrow_value *const *fields,
    size_t field_count,
    morrow_value **out_val
);

morrow_status morrow_value_variant_new(
    morrow_str type_name,
    morrow_str variant_name,
    morrow_value *const *fields,
    size_t field_count,
    morrow_value **out_val
);

/* Value inspection (borrowed views) */
morrow_value_kind morrow_value_kind_get(const morrow_value *val);
morrow_status morrow_value_as_bool(const morrow_value *val, bool *out);
morrow_status morrow_value_as_int(const morrow_value *val, int64_t *out);
morrow_status morrow_value_as_float(const morrow_value *val, double *out);
morrow_status morrow_value_as_str(const morrow_value *val, morrow_str *out);
size_t morrow_value_len(const morrow_value *val);
const morrow_value *morrow_value_list_get(const morrow_value *val, size_t index);
const morrow_value *morrow_value_field_get(const morrow_value *val, size_t index);
morrow_status morrow_value_map_entry(
    const morrow_value *val,
    size_t index,
    morrow_value_kind *out_key_kind,
    int64_t *out_int_key,
    morrow_str *out_str_key,
    const morrow_value **out_value
);
morrow_status morrow_value_type_name(const morrow_value *val, morrow_str *out);
morrow_status morrow_value_variant_name(const morrow_value *val, morrow_str *out);
morrow_status morrow_value_format_canonical(const morrow_value *val, morrow_buffer **out_buf);
void morrow_value_free(morrow_value *val);


/* Strict configuration (optional; present only when libmorrow_ffi is built with the
 * `config` Cargo feature: `cargo build -p morrow-ffi --features config`).
 *
 * Compile a configuration once, then fold ordered sparse JSON layers into the typed
 * arguments of a pure export. Records merge field by field; lists, maps, options and
 * tagged values replace as a unit; omitted fields take the source defaults. Unknown
 * fields, wrong types, out-of-range integers, and (with MORROW_CONFIG_DENY_CONFLICTS)
 * distinct writes to one leaf are rejected before the export runs. The export's own
 * predicates and contracts run under the caller's limits.
 *
 * Failures set morrow_last_error(). Composition and evaluation failures return
 * MORROW_ERR_CONFIG (or MORROW_ERR_TRAP / MORROW_ERR_NOT_FOUND) and, when out_error_json
 * is non-NULL, a caller-owned report:
 *   {"kind":"conflict","message":"..","path":"web.port"|null,"layer":"local"|null,
 *    "previous_layer":"base"|null}
 * Composition kinds: invalid_document, invalid_value, unknown_field, missing_value,
 * conflict, out_of_range, limit, unobserved, export. Evaluation kinds: trap, domain
 * (the export returned Result::Err), impure_export, arity, decode, format, link. */
typedef struct morrow_config morrow_config;

typedef struct morrow_config_layer {
    morrow_str name; /* label used in reports, e.g. a file name */
    morrow_str json; /* one JSON object of named export arguments */
} morrow_config_layer;

#define MORROW_CONFIG_DENY_CONFLICTS 1u

typedef enum morrow_config_format {
    MORROW_CONFIG_JSON = 0,        /* compact typed JSON, newline-terminated */
    MORROW_CONFIG_JSON_PRETTY = 1,
    MORROW_CONFIG_YAML = 2,
    MORROW_CONFIG_TOML = 3,        /* record or map results only */
    MORROW_CONFIG_KDL = 4          /* record or map results only */
} morrow_config_format;

/* Returns MORROW_ERR_COMPILE with *out_diags (when non-NULL) on failure. */
morrow_status morrow_config_compile(
    const morrow_sources *sources,
    morrow_str root_module,
    morrow_config **out_config,
    morrow_diagnostics **out_diags
);
void morrow_config_free(morrow_config *config);
/* Share the compiled image as an ordinary program; the caller owns *out_program. */
morrow_status morrow_config_program(const morrow_config *config, morrow_program **out_program);
/* JSON Schema (draft 2020-12) of one complete input document, with source defaults and
 * integer bounds. Returns MORROW_ERR_NOT_FOUND for an unknown export. */
morrow_status morrow_config_input_schema_json(
    const morrow_config *config,
    morrow_str export_name,
    morrow_buffer **out_json
);
/* JSON Schema of a successful strict result. Unwraps the outer Result, if present. */
morrow_status morrow_config_output_schema_json(
    const morrow_config *config,
    morrow_str export_name,
    morrow_buffer **out_json
);
/* Report every write to PATH. Record leaves use morrow-config-explanation v1.
 * Paths through collections, options and tagged payloads use v2 with presence
 * and replacement events. FLAGS is 0 or MORROW_CONFIG_DENY_CONFLICTS. */
morrow_status morrow_config_explain_json(
    const morrow_config *config,
    morrow_str export_name,
    const morrow_config_layer *layers,
    size_t layer_count,
    uint32_t flags,
    morrow_str path,
    morrow_buffer **out_json,
    morrow_buffer **out_error_json
);
/* Compare plans with and without one uniquely named LAYER under equal LIMITS
 * (NULL for defaults). The morrow-config-layer-effect v1 report includes
 * either plan's failure. An invalid request returns an error status. */
morrow_status morrow_config_layer_effect_json(
    const morrow_config *config,
    morrow_str export_name,
    const morrow_config_layer *layers,
    size_t layer_count,
    uint32_t flags,
    morrow_str layer,
    const morrow_limits *limits,
    morrow_buffer **out_json,
    morrow_buffer **out_error_json
);
/* Compose LAYERS and run the pure export on a fresh VM. LIMITS may be NULL for the
 * defaults; FORMAT is a morrow_config_format. Every out-parameter may be NULL. On
 * MORROW_ERR_TRAP, *out_trap holds the trap and *out_stats its counters. */
morrow_status morrow_config_evaluate(
    const morrow_config *config,
    morrow_str export_name,
    const morrow_config_layer *layers,
    size_t layer_count,
    uint32_t flags,
    const morrow_limits *limits,
    uint32_t format,
    morrow_buffer **out_text,
    morrow_value **out_value,
    morrow_stats *out_stats,
    morrow_trap **out_trap,
    morrow_buffer **out_error_json
);

/* Reusable pure configuration session (`morrow_config_session`), backed by Rust
 * `ConfigSession`. Reuses one immutable program's execution plan and VM with an
 * optional bounded LRU result cache keyed by export, exact typed arguments, and
 * all three limits (fuel, memory_bytes, call_depth).
 *
 * Only successful pure results are retained; traps, domain errors, impure exports,
 * and entries exceeding max_bytes are never cached. Cache hits return a fresh copy
 * of the value and the original deterministic morrow_stats. Handles are not
 * thread-safe; use one session per thread. */
typedef struct morrow_config_session morrow_config_session;

#define MORROW_CONFIG_SESSION_DEFAULT_BYTES (16u * 1024u * 1024u)

typedef struct morrow_config_cache_stats {
    uint64_t hits;
    uint64_t misses;
    uint64_t evictions;
    uint64_t refused;
    uint64_t oversized;
    uint64_t cached_results;
    uint64_t retained_bytes;
} morrow_config_cache_stats;

/* Create a session tied to CONFIG for both layer evaluation and typed calls.
 * CAPACITY is the max cached entry count (0 disables result caching while still
 * reusing the prepared VM and execution plan). MAX_BYTES bounds retained value
 * weight; use MORROW_CONFIG_SESSION_DEFAULT_BYTES for 16 MiB. The session stays
 * valid after CONFIG is freed. */
morrow_status morrow_config_session_new(
    const morrow_config *config,
    size_t capacity,
    size_t max_bytes,
    morrow_config_session **out_session
);
/* Create a session tied to an ordinary compiled PROGRAM image for typed calls
 * (layer evaluation requires source metadata from morrow_config). The session
 * stays valid after PROGRAM is freed. */
morrow_status morrow_config_session_from_program(
    const morrow_program *program,
    size_t capacity,
    size_t max_bytes,
    morrow_config_session **out_session
);
void morrow_config_session_free(morrow_config_session *session);
/* Copy cache counters and current occupancy into *out_stats. */
morrow_status morrow_config_session_stats(
    const morrow_config_session *session,
    morrow_config_cache_stats *out_stats
);
/* Drop all retained entries and reset retained_bytes to 0. Cumulative counters
 * (hits, misses, evictions, refused, oversized) are preserved. NULL is a no-op. */
void morrow_config_session_clear(morrow_config_session *session);
/* Compose LAYERS and evaluate the pure export through SESSION's bounded cache.
 * Requires a session created from morrow_config. LIMITS may be NULL for defaults;
 * FORMAT is a morrow_config_format. Every out-parameter may be NULL. On success,
 * *out_cache_hit reports whether the cached outcome was reused and *out_stats
 * holds the deterministic run counters (identical on hits and misses). */
morrow_status morrow_config_session_evaluate(
    morrow_config_session *session,
    morrow_str export_name,
    const morrow_config_layer *layers,
    size_t layer_count,
    uint32_t flags,
    const morrow_limits *limits,
    uint32_t format,
    morrow_buffer **out_text,
    morrow_value **out_value,
    morrow_stats *out_stats,
    bool *out_cache_hit,
    morrow_trap **out_trap,
    morrow_buffer **out_error_json
);
/* Evaluate the pure export on SESSION with borrowed typed ARGS. Works for
 * sessions created from either morrow_config or morrow_program. LIMITS may be
 * NULL for defaults; FORMAT is a morrow_config_format. Every out-parameter may
 * be NULL. */
morrow_status morrow_config_session_call(
    morrow_config_session *session,
    morrow_str export_name,
    const morrow_value *const *args,
    size_t argc,
    const morrow_limits *limits,
    uint32_t format,
    morrow_buffer **out_text,
    morrow_value **out_value,
    morrow_stats *out_stats,
    bool *out_cache_hit,
    morrow_trap **out_trap,
    morrow_buffer **out_error_json
);

#ifdef __cplusplus
}
#endif

#endif /* MORROW_H */
