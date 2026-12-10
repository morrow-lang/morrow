/*
 * Strict C99 smoke test for the Morrow C ABI.
 *
 * Build and run from the repository root after `cargo build -p morrow-ffi`:
 *
 *   cc -std=c99 -Wall -Wextra -Wpedantic -Werror -Ic/include c/tests/smoke.c \
 *      target/debug/libmorrow_ffi.a -lpthread -ldl -lm -o /tmp/morrow_c_smoke
 *   /tmp/morrow_c_smoke && rm -f /tmp/morrow_c_smoke
 */

#include "morrow.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures = 0;

#define CHECK(cond)                                                              \
    do {                                                                         \
        if (!(cond)) {                                                           \
            fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, #cond); \
            failures++;                                                          \
        }                                                                        \
    } while (0)

#define CHECK_OK(expr) CHECK((expr) == MORROW_OK)

static morrow_str str_of(const char *text) {
    morrow_str s;
    s.ptr = text;
    s.len = strlen(text);
    return s;
}

static int str_eq(morrow_str s, const char *text) {
    size_t len = strlen(text);
    return s.len == len && (len == 0 || memcmp(s.ptr, text, len) == 0);
}

static int str_contains(morrow_str s, const char *needle) {
    size_t n = strlen(needle);
    size_t i;
    if (n > s.len) {
        return 0;
    }
    for (i = 0; i + n <= s.len; i++) {
        if (memcmp(s.ptr + i, needle, n) == 0) {
            return 1;
        }
    }
    return 0;
}

/* Canonical text of a value, compared against `expected`. */
static int canonical_eq(const morrow_value *val, const char *expected) {
    morrow_buffer *buf = NULL;
    morrow_bytes bytes;
    int eq;
    if (morrow_value_format_canonical(val, &buf) != MORROW_OK) {
        return 0;
    }
    bytes = morrow_buffer_bytes(buf);
    eq = bytes.len == strlen(expected) && memcmp(bytes.ptr, expected, bytes.len) == 0;
    if (!eq) {
        fprintf(stderr, "canonical mismatch: got '%.*s', want '%s'\n", (int)bytes.len,
                (const char *)bytes.ptr, expected);
    }
    morrow_buffer_free(buf);
    return eq;
}

static morrow_value *string_value(const char *text) {
    morrow_value *out = NULL;
    CHECK_OK(morrow_value_string(str_of(text), &out));
    return out;
}

static morrow_value *float_value(double v) {
    morrow_value *out = NULL;
    CHECK_OK(morrow_value_float(v, &out));
    return out;
}

static morrow_program *compile_modules(const char *const *names, const char *const *texts,
                                       size_t count, const char *root) {
    morrow_sources *sources = morrow_sources_new();
    morrow_program *program = NULL;
    morrow_diagnostics *diags = NULL;
    size_t i;
    for (i = 0; i < count; i++) {
        CHECK_OK(morrow_sources_add(sources, str_of(names[i]), str_of(texts[i])));
    }
    if (morrow_compile(sources, str_of(root), &program, &diags) != MORROW_OK) {
        morrow_str json = morrow_diagnostics_json(diags);
        fprintf(stderr, "compile failed: %.*s\n", (int)json.len, json.ptr);
        failures++;
    }
    morrow_diagnostics_free(diags);
    morrow_sources_free(sources);
    return program;
}

static const morrow_limits default_limits = {100000u, 1024u * 1024u, 64u};

/* ---------------------------------------------------------------------- */

static void test_abi_and_layout(void) {
    CHECK(morrow_abi_version() == MORROW_ABI_VERSION);
    CHECK(sizeof(morrow_str) == 2 * sizeof(size_t));
    CHECK(sizeof(morrow_limits) == 24);
    CHECK(sizeof(morrow_stats) == 16);
    CHECK(sizeof(morrow_status) == 4);
}

static void test_diagnostics(void) {
    morrow_sources *sources = morrow_sources_new();
    morrow_program *program = NULL;
    morrow_diagnostics *diags = NULL;
    morrow_str json;
    const char bad_utf8[] = {(char)0xff, (char)0xfe};
    morrow_str bad;
    bad.ptr = bad_utf8;
    bad.len = sizeof bad_utf8;

    CHECK(morrow_sources_add(sources, str_of("main"), bad) == MORROW_ERR_UTF8);
    CHECK_OK(morrow_sources_add(sources, str_of("main"),
                                str_of("pub fn main() -> Int {\n    \"nope\"\n}\n")));
    CHECK(morrow_compile(sources, str_of("main"), &program, &diags) == MORROW_ERR_COMPILE);
    CHECK(program == NULL);
    CHECK(diags != NULL);
    CHECK(morrow_diagnostics_count(diags) >= 1);
    json = morrow_diagnostics_json(diags);
    CHECK(str_contains(json, "\"ok\":false"));
    CHECK(str_contains(json, "\"module\":\"main\""));
    CHECK(str_contains(json, "\"line\":2"));
    morrow_diagnostics_free(diags);
    morrow_sources_free(sources);
}

static void test_bytecode_roundtrip(void) {
    const char *names[] = {"main"};
    const char *texts[] = {"pub fn main() -> Int {\n    6 * 7\n}\n"};
    morrow_program *program = compile_modules(names, texts, 1, "main");
    morrow_program *reloaded = NULL;
    morrow_program *broken = NULL;
    morrow_buffer *buf = NULL;
    morrow_bytes bytes;
    morrow_linker *linker;
    morrow_instance *instance = NULL;
    morrow_vm *vm;
    morrow_value *result = NULL;
    morrow_trap *trap = NULL;
    morrow_stats stats;
    int64_t n = 0;

    CHECK(morrow_program_logical_size(program) > 0);
    CHECK_OK(morrow_program_encode(program, &buf));
    bytes = morrow_buffer_bytes(buf);
    CHECK(bytes.len > 4);
    CHECK_OK(morrow_program_load(bytes.ptr, bytes.len, &reloaded));
    CHECK(morrow_program_load(bytes.ptr, bytes.len / 2, &broken) == MORROW_ERR_BAD_BYTECODE);
    CHECK(broken == NULL);
    morrow_buffer_free(buf);
    morrow_program_free(program);

    linker = morrow_linker_new();
    CHECK_OK(morrow_linker_instantiate(linker, reloaded, &instance));
    morrow_program_free(reloaded); /* the instance keeps the program alive */
    vm = morrow_vm_new();
    CHECK_OK(morrow_vm_call(vm, instance, str_of("main"), NULL, 0, NULL, &result, &trap, &stats));
    CHECK(morrow_value_as_int(result, &n) == MORROW_OK && n == 42);
    CHECK(stats.fuel_used > 0);
    morrow_value_free(result);
    CHECK(morrow_vm_call(vm, instance, str_of("missing"), NULL, 0, NULL, &result, &trap, &stats) ==
          MORROW_ERR_NOT_FOUND);
    morrow_vm_free(vm);
    morrow_instance_free(instance);
    morrow_linker_free(linker);
}

/* ---------------------------------------------------------------------- */

typedef struct host_state {
    morrow_vm *vm;
    const morrow_instance *instance;
    int lookups;
    int dropped;
    morrow_status reentrant_status;
} host_state;

static morrow_status lookup_cb(void *userdata, morrow_call *call, const morrow_value *const *args,
                               size_t argc, morrow_value **out_result) {
    host_state *state = (host_state *)userdata;
    morrow_str key;
    (void)call;
    state->lookups++;
    if (argc != 1 || morrow_value_as_str(args[0], &key) != MORROW_OK) {
        return MORROW_ERR_TYPE;
    }
    *out_result = morrow_value_int(str_eq(key, "a") ? 10 : 32);
    return MORROW_OK;
}

static morrow_status fail_cb(void *userdata, morrow_call *call, const morrow_value *const *args,
                             size_t argc, morrow_value **out_result) {
    morrow_str msg;
    (void)userdata;
    (void)argc;
    (void)out_result;
    if (morrow_value_as_str(args[0], &msg) == MORROW_OK) {
        morrow_call_set_error(call, msg);
    }
    return MORROW_ERR_INVALID_ARG;
}

static morrow_status burn_cb(void *userdata, morrow_call *call, const morrow_value *const *args,
                             size_t argc, morrow_value **out_result) {
    int64_t amount = 0;
    (void)userdata;
    (void)argc;
    morrow_value_as_int(args[0], &amount);
    *out_result = morrow_value_bool(morrow_call_charge_fuel(call, (uint64_t)amount) == MORROW_OK);
    return MORROW_OK;
}

static morrow_status reenter_cb(void *userdata, morrow_call *call, const morrow_value *const *args,
                                size_t argc, morrow_value **out_result) {
    host_state *state = (host_state *)userdata;
    morrow_value *nested = NULL;
    morrow_trap *trap = NULL;
    (void)call;
    (void)args;
    (void)argc;
    state->reentrant_status = morrow_vm_call(state->vm, state->instance, str_of("leaf"), NULL, 0,
                                             NULL, &nested, &trap, NULL);
    *out_result = morrow_value_int(7);
    return MORROW_OK;
}

static void drop_state(void *userdata) {
    ((host_state *)userdata)->dropped++;
}

static void test_host_callbacks(void) {
    const char *names[] = {"host", "plugin"};
    const char *texts[] = {
        "pub extern fn lookup(key: String) -> Int\n"
        "pub extern fn fail(msg: String) -> Int\n"
        "pub extern fn burn(amount: Int) -> Bool\n"
        "pub extern fn reenter() -> Int\n",
        "import host\n"
        "\n"
        "pub fn sum(a: String, b: String) -> Int {\n"
        "    host.lookup(a) + host.lookup(b)\n"
        "}\n"
        "\n"
        "pub fn explode(msg: String) -> Int {\n"
        "    host.fail(msg)\n"
        "}\n"
        "\n"
        "pub fn burn(amount: Int) -> Bool {\n"
        "    host.burn(amount)\n"
        "}\n"
        "\n"
        "pub fn outer() -> Int {\n"
        "    host.reenter()\n"
        "}\n"
        "\n"
        "pub fn leaf() -> Int {\n"
        "    1\n"
        "}\n",
    };
    morrow_program *program = compile_modules(names, texts, 2, "plugin");
    host_state state;
    morrow_linker *linker = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_value *args[2];
    morrow_value *result = NULL;
    morrow_trap *trap = NULL;
    morrow_stats base;
    morrow_stats stats;

    memset(&state, 0, sizeof state);
    state.vm = vm;

    CHECK(morrow_linker_instantiate(linker, program, &instance) == MORROW_ERR_LINK);
    CHECK_OK(morrow_linker_bind(linker, str_of("host.lookup"), lookup_cb, &state, drop_state));
    CHECK_OK(morrow_linker_bind(linker, str_of("host.fail"), fail_cb, NULL, NULL));
    CHECK_OK(morrow_linker_bind(linker, str_of("host.burn"), burn_cb, NULL, NULL));
    CHECK_OK(morrow_linker_bind(linker, str_of("host.reenter"), reenter_cb, &state, NULL));
    CHECK(morrow_linker_bind(linker, str_of("host.fail"), fail_cb, NULL, NULL) == MORROW_ERR_LINK);
    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));
    state.instance = instance;
    morrow_program_free(program);

    /* Multi-module call with userdata. */
    args[0] = string_value("a");
    args[1] = string_value("b");
    CHECK_OK(morrow_vm_call(vm, instance, str_of("sum"), (const morrow_value *const *)args, 2,
                            &default_limits, &result, &trap, &stats));
    CHECK(canonical_eq(result, "42"));
    CHECK(state.lookups == 2);
    morrow_value_free(result);
    morrow_value_free(args[0]);
    morrow_value_free(args[1]);

    /* HostError with a custom message. */
    args[0] = string_value("disk on fire");
    CHECK(morrow_vm_call(vm, instance, str_of("explode"), (const morrow_value *const *)args, 1,
                         &default_limits, &result, &trap, &stats) == MORROW_ERR_TRAP);
    CHECK(result == NULL);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_HOST_ERROR);
    CHECK(str_eq(morrow_trap_message(trap), "disk on fire"));
    CHECK(str_contains(morrow_trap_json(trap), "\"trap\":\"HostError\""));
    morrow_trap_free(trap);
    morrow_value_free(args[0]);

    /* Host fuel charging costs exactly the charged amount. */
    args[0] = morrow_value_int(0);
    CHECK_OK(morrow_vm_call(vm, instance, str_of("burn"), (const morrow_value *const *)args, 1,
                            &default_limits, &result, &trap, &base));
    morrow_value_free(result);
    morrow_value_free(args[0]);
    args[0] = morrow_value_int(25);
    CHECK_OK(morrow_vm_call(vm, instance, str_of("burn"), (const morrow_value *const *)args, 1,
                            &default_limits, &result, &trap, &stats));
    CHECK(canonical_eq(result, "true"));
    CHECK(stats.fuel_used == base.fuel_used + 25);
    morrow_value_free(result);
    morrow_value_free(args[0]);

    /* Charging past the budget traps with OutOfFuel. */
    args[0] = morrow_value_int(1000000);
    CHECK(morrow_vm_call(vm, instance, str_of("burn"), (const morrow_value *const *)args, 1,
                         &default_limits, &result, &trap, &stats) == MORROW_ERR_TRAP);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_OUT_OF_FUEL);
    morrow_trap_free(trap);
    morrow_value_free(args[0]);

    /* Re-entering the same VM from a callback is rejected. */
    CHECK_OK(morrow_vm_call(vm, instance, str_of("outer"), NULL, 0, NULL, &result, &trap, &stats));
    CHECK(canonical_eq(result, "7"));
    CHECK(state.reentrant_status == MORROW_ERR_REENTRANT);
    morrow_value_free(result);

    /* drop_userdata runs once, after the linker and the instance are both freed. */
    morrow_linker_free(linker);
    CHECK(state.dropped == 0);
    morrow_instance_free(instance);
    CHECK(state.dropped == 1);
    morrow_vm_free(vm);
}

/* ---------------------------------------------------------------------- */

static void test_traps(void) {
    const char *names[] = {"main"};
    const char *texts[] = {
        "pub fn spin(n: Int) -> Int {\n"
        "    let mut i = 0\n"
        "    while i < n {\n"
        "        i += 1\n"
        "    }\n"
        "    i\n"
        "}\n"
        "\n"
        "pub fn grow(n: Int) -> List<Int> {\n"
        "    let mut xs: List<Int> = []\n"
        "    for i in 0..n {\n"
        "        xs.push(i)\n"
        "    }\n"
        "    xs\n"
        "}\n",
    };
    morrow_program *program = compile_modules(names, texts, 1, "main");
    morrow_linker *linker = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_value *arg = morrow_value_int(500);
    const morrow_value *const *args = (const morrow_value *const *)&arg;
    morrow_value *result = NULL;
    morrow_trap *trap = NULL;
    morrow_stats stats;
    morrow_stats trap_stats;
    morrow_limits limits = default_limits;
    morrow_str json;

    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));

    CHECK_OK(morrow_vm_call(vm, instance, str_of("spin"), args, 1, &limits, &result, &trap, &stats));
    morrow_value_free(result);
    limits.fuel = stats.fuel_used - 1;
    CHECK(morrow_vm_call(vm, instance, str_of("spin"), args, 1, &limits, &result, &trap, &stats) ==
          MORROW_ERR_TRAP);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_OUT_OF_FUEL);
    trap_stats = morrow_trap_stats(trap);
    CHECK(trap_stats.fuel_used == stats.fuel_used);
    json = morrow_trap_json(trap);
    CHECK(str_contains(json, "\"trap\":\"OutOfFuel\""));
    CHECK(str_contains(json, "\"func\":\"spin\""));
    morrow_trap_free(trap);

    limits = default_limits;
    CHECK_OK(morrow_vm_call(vm, instance, str_of("grow"), args, 1, &limits, &result, &trap, &stats));
    CHECK(morrow_value_len(result) == 500);
    morrow_value_free(result);
    limits.memory_bytes = stats.mem_peak - 1;
    CHECK(morrow_vm_call(vm, instance, str_of("grow"), args, 1, &limits, &result, &trap, &stats) ==
          MORROW_ERR_TRAP);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_OUT_OF_MEMORY);
    CHECK(str_contains(morrow_trap_json(trap), "\"trap\":\"OutOfMemory\""));
    morrow_trap_free(trap);

    morrow_value_free(arg);
    morrow_vm_free(vm);
    morrow_instance_free(instance);
    morrow_linker_free(linker);
    morrow_program_free(program);
}

/* ---------------------------------------------------------------------- */

static void test_values(void) {
    const char *names[] = {"main"};
    const char *texts[] = {
        "pub record Point {\n"
        "    x: Int,\n"
        "    y: Float,\n"
        "}\n"
        "\n"
        "pub enum Shape {\n"
        "    Circle(Float),\n"
        "    Dot,\n"
        "}\n"
        "\n"
        "pub record All {\n"
        "    unit: Unit,\n"
        "    flag: Bool,\n"
        "    count: Int,\n"
        "    ratio: Float,\n"
        "    name: String,\n"
        "    tags: List<String>,\n"
        "    scores: Map<String, Int>,\n"
        "    origin: Point,\n"
        "    shape: Shape,\n"
        "}\n"
        "\n"
        "pub fn echo(a: All) -> All {\n"
        "    a\n"
        "}\n",
    };
    const char *expected =
        "All((), true, -12, 0.25, \"hi\", [\"x\", \"y\"], [\"amy\": 2, \"zed\": 3], "
        "Point(3, 0.0), Shape::Circle(1.5))";
    morrow_program *program = compile_modules(names, texts, 1, "main");
    morrow_linker *linker = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_value *tags = morrow_value_list_new();
    morrow_value *scores = morrow_value_map_new();
    morrow_value *point_fields[2];
    morrow_value *circle_fields[1];
    morrow_value *fields[9];
    morrow_value *origin = NULL;
    morrow_value *shape = NULL;
    morrow_value *all = NULL;
    morrow_value *result = NULL;
    morrow_value *bad = NULL;
    morrow_trap *trap = NULL;
    const morrow_value *entry = NULL;
    const morrow_value *field;
    morrow_value_kind key_kind = MORROW_VAL_UNIT;
    int64_t int_key = 0;
    morrow_str str_key;
    morrow_str text;
    bool flag = false;
    double ratio = 0.0;
    int64_t count = 0;

    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));

    CHECK(morrow_value_float(1.0 / 0.0, &bad) == MORROW_ERR_NON_FINITE);
    CHECK(bad == NULL);

    CHECK_OK(morrow_value_list_push(tags, string_value("x")));
    CHECK_OK(morrow_value_list_push(tags, string_value("y")));
    CHECK_OK(morrow_value_map_insert_str(scores, str_of("zed"), morrow_value_int(1)));
    CHECK_OK(morrow_value_map_insert_str(scores, str_of("amy"), morrow_value_int(2)));
    CHECK_OK(morrow_value_map_insert_str(scores, str_of("zed"), morrow_value_int(3)));
    CHECK(morrow_value_map_insert_int(scores, 1, morrow_value_int(0)) == MORROW_ERR_TYPE);

    point_fields[0] = morrow_value_int(3);
    point_fields[1] = float_value(-0.0);
    CHECK_OK(morrow_value_record_new(str_of("Point"), point_fields, 2, &origin));
    circle_fields[0] = float_value(1.5);
    CHECK_OK(morrow_value_variant_new(str_of("Shape"), str_of("Circle"), circle_fields, 1, &shape));

    fields[0] = morrow_value_unit();
    fields[1] = morrow_value_bool(true);
    fields[2] = morrow_value_int(-12);
    fields[3] = float_value(0.25);
    fields[4] = string_value("hi");
    fields[5] = tags;
    fields[6] = scores;
    fields[7] = origin;
    fields[8] = shape;
    CHECK_OK(morrow_value_record_new(str_of("All"), fields, 9, &all));
    CHECK(canonical_eq(all, expected));

    CHECK_OK(morrow_vm_call(vm, instance, str_of("echo"), (const morrow_value *const *)&all, 1,
                            NULL, &result, &trap, NULL));
    CHECK(canonical_eq(result, expected));

    CHECK(morrow_value_kind_get(result) == MORROW_VAL_RECORD);
    CHECK(morrow_value_len(result) == 9);
    CHECK_OK(morrow_value_type_name(result, &text));
    CHECK(str_eq(text, "All"));
    CHECK(morrow_value_kind_get(morrow_value_field_get(result, 0)) == MORROW_VAL_UNIT);
    CHECK_OK(morrow_value_as_bool(morrow_value_field_get(result, 1), &flag));
    CHECK(flag);
    CHECK_OK(morrow_value_as_int(morrow_value_field_get(result, 2), &count));
    CHECK(count == -12);
    CHECK_OK(morrow_value_as_float(morrow_value_field_get(result, 3), &ratio));
    CHECK(ratio == 0.25);
    CHECK_OK(morrow_value_as_str(morrow_value_field_get(result, 4), &text));
    CHECK(str_eq(text, "hi"));

    field = morrow_value_field_get(result, 5);
    CHECK(morrow_value_kind_get(field) == MORROW_VAL_LIST);
    CHECK(morrow_value_len(field) == 2);
    CHECK_OK(morrow_value_as_str(morrow_value_list_get(field, 1), &text));
    CHECK(str_eq(text, "y"));
    CHECK(morrow_value_list_get(field, 2) == NULL);

    field = morrow_value_field_get(result, 6);
    CHECK(morrow_value_kind_get(field) == MORROW_VAL_MAP);
    CHECK_OK(morrow_value_map_entry(field, 0, &key_kind, &int_key, &str_key, &entry));
    CHECK(key_kind == MORROW_VAL_STRING);
    CHECK(str_eq(str_key, "amy"));
    CHECK(canonical_eq(entry, "2"));
    CHECK(morrow_value_map_entry(field, 5, &key_kind, &int_key, &str_key, &entry) ==
          MORROW_ERR_NOT_FOUND);

    field = morrow_value_field_get(result, 8);
    CHECK(morrow_value_kind_get(field) == MORROW_VAL_VARIANT);
    CHECK_OK(morrow_value_variant_name(field, &text));
    CHECK(str_eq(text, "Circle"));
    CHECK_OK(morrow_value_type_name(field, &text));
    CHECK(str_eq(text, "Shape"));
    CHECK(morrow_value_field_get(result, 9) == NULL);

    morrow_value_free(result);
    morrow_value_free(all);
    morrow_vm_free(vm);
    morrow_instance_free(instance);
    morrow_linker_free(linker);
    morrow_program_free(program);
}

/* ---------------------------------------------------------------------- */
/* Stepped runs, deferred host calls, and capability manifests            */

static int buffer_eq(morrow_buffer *buf, const char *expected) {
    morrow_bytes bytes = morrow_buffer_bytes(buf);
    int eq = bytes.len == strlen(expected) && memcmp(bytes.ptr, expected, bytes.len) == 0;
    if (!eq) {
        fprintf(stderr, "buffer mismatch: got '%.*s', want '%s'\n", (int)bytes.len,
                (const char *)bytes.ptr, expected);
    }
    morrow_buffer_free(buf);
    return eq;
}

static int stats_eq(morrow_stats a, morrow_stats b) {
    return a.fuel_used == b.fuel_used && a.mem_peak == b.mem_peak;
}

static void test_stepped_slicing(void) {
    const char *names[] = {"main"};
    const char *texts[] = {"pub fn spin(n: Int) -> Int {\n"
                           "    let mut i = 0\n"
                           "    while i < n {\n"
                           "        i += 1\n"
                           "    }\n"
                           "    i\n"
                           "}\n"};
    morrow_program *program = compile_modules(names, texts, 1, "main");
    morrow_linker *linker = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_value *n = morrow_value_int(300);
    const morrow_value *args[1];
    morrow_value *result = NULL;
    morrow_trap *trap = NULL;
    morrow_stats blocking;
    morrow_stats stats;
    morrow_step_kind kind = MORROW_STEP_DONE;
    morrow_status status;
    int slices = 0;

    args[0] = n;
    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));
    CHECK_OK(morrow_vm_call(vm, instance, str_of("spin"), args, 1, &default_limits, &result,
                            &trap, &blocking));
    morrow_value_free(result);
    result = NULL;

    /* Fuel-sliced run: same result, fuel, and peak memory as the blocking call. */
    CHECK_OK(morrow_vm_start(vm, instance, str_of("spin"), args, 1, &default_limits, &trap));
    CHECK(morrow_vm_start(vm, instance, str_of("spin"), args, 1, &default_limits, &trap) ==
          MORROW_ERR_REENTRANT);
    do {
        status = morrow_vm_resume(vm, 50, &kind, &result, &trap, &stats);
        slices++;
    } while (status == MORROW_OK && kind == MORROW_STEP_YIELDED);
    CHECK(status == MORROW_OK);
    CHECK(kind == MORROW_STEP_DONE);
    CHECK(slices > 5);
    CHECK(canonical_eq(result, "300"));
    CHECK(stats_eq(stats, blocking));
    morrow_value_free(result);
    result = NULL;

    /* Cancel mid-run, then the VM is idle and reusable. */
    CHECK_OK(morrow_vm_start(vm, instance, str_of("spin"), args, 1, &default_limits, NULL));
    CHECK_OK(morrow_vm_resume(vm, 10, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_YIELDED);
    morrow_vm_cancel(vm);
    morrow_vm_cancel(vm);
    morrow_vm_cancel(NULL);
    CHECK(morrow_vm_resume(vm, 10, &kind, NULL, NULL, NULL) == MORROW_ERR_INVALID_ARG);
    CHECK_OK(morrow_vm_call(vm, instance, str_of("spin"), args, 1, &default_limits, &result,
                            NULL, &stats));
    CHECK(stats_eq(stats, blocking));
    morrow_value_free(result);

    morrow_value_free(n);
    morrow_vm_free(vm);
    morrow_instance_free(instance);
    morrow_linker_free(linker);
    morrow_program_free(program);
}

static void test_deferred_host_calls(void) {
    const char *names[] = {"host", "plugin"};
    const char *texts[] = {
        "pub extern fn lookup(key: String) -> Int\n"
        "pub extern fn log(msg: String) -> Unit\n",
        "import host\n"
        "\n"
        "pub fn sum(a: String, b: String) -> Int {\n"
        "    host.log(a)\n"
        "    host.lookup(a) + host.lookup(b)\n"
        "}\n"
        "\n"
        "pub fn pure() -> Int {\n"
        "    1\n"
        "}\n",
    };
    morrow_program *program = compile_modules(names, texts, 2, "plugin");
    morrow_linker *linker = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_buffer *buf = NULL;
    morrow_value *a = string_value("a");
    morrow_value *b = string_value("b");
    const morrow_value *args[2];
    const morrow_value *const *call_args = NULL;
    size_t call_argc = 0;
    morrow_str name;
    morrow_str key;
    morrow_value *result = NULL;
    morrow_trap *trap = NULL;
    morrow_stats stats;
    morrow_step_kind kind = MORROW_STEP_DONE;
    morrow_status status;
    int logs = 0;
    int lookups = 0;

    /* Static capability reachability, before anything runs. */
    CHECK_OK(morrow_program_reaches_json(program, str_of("sum"), &buf));
    CHECK(buffer_eq(buf, "[\"host.log\",\"host.lookup\"]"));
    CHECK_OK(morrow_program_reaches_json(program, str_of("pure"), &buf));
    CHECK(buffer_eq(buf, "[]"));
    buf = NULL;
    CHECK(morrow_program_reaches_json(program, str_of("nope"), &buf) == MORROW_ERR_NOT_FOUND);
    CHECK(buf == NULL);
    CHECK_OK(morrow_program_schema_json(program, &buf));
    {
        morrow_bytes bytes = morrow_buffer_bytes(buf);
        morrow_str json;
        json.ptr = (const char *)bytes.ptr;
        json.len = bytes.len;
        CHECK(str_contains(json, "\"schema_version\":1"));
        CHECK(str_contains(json, "\"program_sha256\":\""));
        CHECK(str_contains(json, "{\"may_call\":[\"host.log\",\"host.lookup\"],\"name\":\"sum\","
                                 "\"params\":[\"String\",\"String\"],\"returns\":\"Int\"}"));
        CHECK(str_contains(json, "{\"name\":\"host.log\",\"params\":[\"String\"],"
                                 "\"returns\":\"Unit\"}"));
        morrow_buffer_free(buf);
    }

    /* A program never widens against itself; it satisfies its own derived contract. */
    CHECK_OK(morrow_program_reach_diff_json(program, program, &buf));
    {
        morrow_bytes bytes = morrow_buffer_bytes(buf);
        morrow_str json;
        json.ptr = (const char *)bytes.ptr;
        json.len = bytes.len;
        CHECK(str_contains(json, "\"widened\":false,\"changed\":false"));
        morrow_buffer_free(buf);
    }
    {
        static const char contract[] =
            "{\"schema_version\":1,\"interface\":\"host\",\"exports\":[{\"name\":\"sum\","
            "\"signature\":\"(String, String) -> Int\",\"types\":{}}],\"externs\":[],\"consts\":[]}";
        CHECK_OK(morrow_program_verify_contract_report_json(program, contract, sizeof contract - 1, &buf));
        morrow_bytes bytes = morrow_buffer_bytes(buf);
        morrow_str json;
        json.ptr = (const char *)bytes.ptr;
        json.len = bytes.len;
        /* The program imports host.log and host.lookup, which this contract omits. */
        CHECK(str_contains(json, "{\"ok\":false,\"errors\":["));
        CHECK(str_contains(json, "\"plugin imports extern `host.log`, which the `host` interface"));
        morrow_buffer_free(buf);
    }

    /* Every extern is deferred: no C callbacks at all. */
    CHECK_OK(morrow_linker_defer(linker, str_of("host.lookup")));
    CHECK_OK(morrow_linker_defer(linker, str_of("host.log")));
    CHECK(morrow_linker_defer(linker, str_of("host.log")) == MORROW_ERR_LINK);
    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));

    args[0] = a;
    args[1] = b;
    CHECK_OK(morrow_vm_start(vm, instance, str_of("sum"), args, 2, &default_limits, &trap));
    /* The run keeps the instance alive. */
    morrow_instance_free(instance);
    instance = NULL;
    for (;;) {
        status = morrow_vm_resume(vm, 1000, &kind, &result, &trap, &stats);
        CHECK(status == MORROW_OK);
        if (status != MORROW_OK || kind == MORROW_STEP_DONE) {
            break;
        }
        if (kind == MORROW_STEP_YIELDED) {
            continue;
        }
        CHECK_OK(morrow_vm_pending_call(vm, &name, &call_args, &call_argc));
        CHECK(call_argc == 1);
        CHECK_OK(morrow_value_as_str(call_args[0], &key));
        if (str_eq(name, "host.log")) {
            logs++;
            CHECK(str_eq(key, "a"));
            CHECK_OK(morrow_vm_provide(vm, morrow_value_unit(), 0));
        } else {
            CHECK(str_eq(name, "host.lookup"));
            lookups++;
            CHECK_OK(morrow_vm_provide(vm, morrow_value_int(str_eq(key, "a") ? 10 : 32), 0));
        }
    }
    CHECK(logs == 1);
    CHECK(lookups == 2);
    CHECK(kind == MORROW_STEP_DONE);
    CHECK(canonical_eq(result, "42"));
    CHECK(stats.fuel_used > 0);
    morrow_value_free(result);
    result = NULL;

    /* Freeze a run waiting on a host call to bytes and thaw it into a second VM. */
    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));
    CHECK_OK(morrow_vm_start(vm, instance, str_of("sum"), args, 2, &default_limits, NULL));
    CHECK_OK(morrow_vm_resume(vm, UINT64_MAX, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK_OK(morrow_vm_snapshot(vm, &buf));
    morrow_vm_cancel(vm);
    {
        morrow_buffer *none = NULL;
        morrow_vm *thawed = morrow_vm_new();
        CHECK(morrow_vm_snapshot(vm, &none) == MORROW_ERR_INVALID_ARG);
        CHECK(none == NULL);
        morrow_bytes ck = morrow_buffer_bytes(buf);
        CHECK(ck.len > 48 && memcmp(ck.ptr, "MRCK", 4) == 0);
        CHECK_OK(morrow_vm_restore(thawed, instance, ck.ptr, ck.len, &default_limits, &kind));
        CHECK(kind == MORROW_STEP_HOST_CALL);
        CHECK_OK(morrow_vm_pending_call(thawed, &name, &call_args, &call_argc));
        CHECK(str_eq(name, "host.log"));
        CHECK_OK(morrow_vm_provide(thawed, morrow_value_unit(), 0));
        for (;;) {
            status = morrow_vm_resume(thawed, 1000, &kind, &result, &trap, &stats);
            CHECK(status == MORROW_OK);
            if (status != MORROW_OK || kind == MORROW_STEP_DONE) {
                break;
            }
            if (kind == MORROW_STEP_YIELDED) {
                continue;
            }
            CHECK_OK(morrow_vm_pending_call(thawed, &name, &call_args, &call_argc));
            CHECK_OK(morrow_value_as_str(call_args[0], &key));
            CHECK_OK(morrow_vm_provide(thawed, morrow_value_int(str_eq(key, "a") ? 10 : 32), 0));
        }
        CHECK(canonical_eq(result, "42"));
        morrow_value_free(result);
        result = NULL;
        /* A damaged checkpoint is refused and leaves the VM idle. */
        CHECK(morrow_vm_restore(thawed, instance, ck.ptr, ck.len - 1, NULL, &kind) ==
              MORROW_ERR_CHECKPOINT);
        CHECK(str_contains(morrow_last_error(), "declares"));
        CHECK(morrow_vm_pending_call(thawed, &name, &call_args, &call_argc) ==
              MORROW_ERR_INVALID_ARG);
        morrow_vm_free(thawed);
        morrow_buffer_free(buf);
        buf = NULL;
    }
    morrow_instance_free(instance);
    instance = NULL;

    /* `provide_error` ends the run; the next resume reports the HostError trap. */
    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));
    CHECK_OK(morrow_vm_start(vm, instance, str_of("sum"), args, 2, NULL, NULL));
    CHECK_OK(morrow_vm_resume(vm, (uint64_t)-1, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK(morrow_vm_provide_error(vm, str_of("log is full")) == MORROW_ERR_TRAP);
    CHECK(morrow_vm_resume(vm, 1, &kind, &result, &trap, &stats) == MORROW_ERR_TRAP);
    CHECK(result == NULL);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_HOST_ERROR);
    CHECK(str_eq(morrow_trap_message(trap), "log is full"));
    morrow_trap_free(trap);
    trap = NULL;

    /* Cancel while a host call is pending. */
    CHECK_OK(morrow_vm_start(vm, instance, str_of("sum"), args, 2, NULL, NULL));
    CHECK_OK(morrow_vm_resume(vm, (uint64_t)-1, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK(morrow_vm_resume(vm, 1, &kind, NULL, NULL, NULL) == MORROW_ERR_INVALID_ARG);
    morrow_vm_cancel(vm);
    CHECK(morrow_vm_pending_call(vm, &name, &call_args, &call_argc) == MORROW_ERR_INVALID_ARG);
    /* A reply nobody is waiting for is still consumed. */
    CHECK(morrow_vm_provide(vm, morrow_value_int(1), 0) == MORROW_ERR_INVALID_ARG);

    /* A blocking call cannot answer deferred externs. */
    CHECK(morrow_vm_call(vm, instance, str_of("sum"), args, 2, NULL, &result, &trap, &stats) ==
          MORROW_ERR_TRAP);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_HOST_ERROR);
    morrow_trap_free(trap);

    /* Freeing a VM with a suspended run releases it. */
    CHECK_OK(morrow_vm_start(vm, instance, str_of("sum"), args, 2, NULL, NULL));
    CHECK_OK(morrow_vm_resume(vm, (uint64_t)-1, &kind, NULL, NULL, NULL));
    morrow_vm_free(vm);

    morrow_value_free(a);
    morrow_value_free(b);
    morrow_instance_free(instance);
    morrow_linker_free(linker);
    morrow_program_free(program);
}

static morrow_str buffer_view(const morrow_buffer *buffer) {
    morrow_bytes bytes = morrow_buffer_bytes(buffer);
    morrow_str view = {(const char *)bytes.ptr, bytes.len};
    return view;
}

static void check_recording(morrow_vm *vm, const morrow_program *program, const char *outcome) {
    morrow_buffer *transcript = NULL;
    morrow_buffer *report = NULL;
    morrow_str json;
    char *different;
    char *reply;

    CHECK_OK(morrow_vm_take_transcript_json(vm, &transcript));
    json = buffer_view(transcript);
    CHECK(str_contains(json, "\"extern\":\"host.lookup\""));
    CHECK_OK(morrow_replay_json(program, json, &report));
    CHECK(str_contains(buffer_view(report), "{\"ok\":true,\"export\":\"run\",\"calls\":1,"));
    CHECK(str_contains(buffer_view(report), outcome));
    CHECK(morrow_last_error().len == 0);
    morrow_buffer_free(report);
    report = NULL;

    /* The JSON stays valid, but the recorded host function no longer matches. */
    different = malloc(json.len + 1);
    CHECK(different != NULL);
    if (different != NULL && json.len != 0) {
        memcpy(different, json.ptr, json.len);
        different[json.len] = '\0';
        reply = strstr(different, "\"extern\":\"host.lookup\"");
        CHECK(reply != NULL);
        if (reply != NULL) {
            reply[strlen("\"extern\":\"host.")] = 'z';
            CHECK(morrow_replay_json(program, str_of(different), &report) == MORROW_ERR_BAD_STATE);
            CHECK(report == NULL);
            CHECK(str_contains(morrow_last_error(), "host call #0 diverged"));
        }
    }
    free(different);

    CHECK(morrow_replay_json(program, str_of("{"), &report) == MORROW_ERR_INVALID_ARG);
    CHECK(report == NULL);
    CHECK(str_contains(morrow_last_error(), "invalid transcript"));
    CHECK_OK(morrow_replay_json(program, json, &report));
    CHECK(morrow_last_error().len == 0);
    morrow_buffer_free(report);
    morrow_buffer_free(transcript);
    transcript = NULL;
    CHECK(morrow_vm_take_transcript_json(vm, &transcript) == MORROW_ERR_NOT_FOUND);
    CHECK(transcript == NULL);
}

static void test_flight_recorder(void) {
    const char *names[] = {"host", "plugin"};
    const char *texts[] = {
        "pub extern fn lookup(key: String) -> Int\n",
        "import host\npub fn run() -> Int { host.lookup(\"a\") + 32 }\n",
    };
    morrow_program *program = compile_modules(names, texts, 2, "plugin");
    morrow_linker *sync = morrow_linker_new();
    morrow_linker *deferred = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_buffer *buffer = NULL;
    morrow_trap *trap = NULL;
    morrow_step_kind kind;
    host_state host = {0};

    CHECK_OK(morrow_linker_bind(sync, str_of("host.lookup"), lookup_cb, &host, NULL));
    CHECK_OK(morrow_linker_instantiate(sync, program, &instance));
    CHECK_OK(morrow_vm_call(vm, instance, str_of("run"), NULL, 0, NULL, NULL, NULL, NULL));
    CHECK(morrow_vm_take_transcript_json(vm, &buffer) == MORROW_ERR_NOT_FOUND);
    CHECK_OK(morrow_vm_set_recording(vm, true));
    CHECK_OK(morrow_vm_call(vm, instance, str_of("run"), NULL, 0, NULL, NULL, NULL, NULL));
    check_recording(vm, program, "\"outcome\":{\"value\":42}");
    CHECK(host.lookups == 2);
    morrow_instance_free(instance);

    CHECK_OK(morrow_linker_defer(deferred, str_of("host.lookup")));
    CHECK_OK(morrow_linker_instantiate(deferred, program, &instance));
    CHECK(morrow_vm_call(vm, instance, str_of("run"), NULL, 0, NULL, NULL, &trap, NULL) ==
          MORROW_ERR_TRAP);
    CHECK(str_contains(morrow_trap_message(trap), "returned a pending reply during a blocking call"));
    morrow_trap_free(trap);
    check_recording(vm, program, "\"trap\":\"HostError\"");

    CHECK_OK(morrow_vm_start(vm, instance, str_of("run"), NULL, 0, NULL, NULL));
    CHECK_OK(morrow_vm_resume(vm, UINT64_MAX, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK(morrow_vm_provide_error(vm, str_of("recorded host failure")) == MORROW_ERR_TRAP);
    /* The trap is recorded as soon as the reply ends the run. */
    check_recording(vm, program, "recorded host failure");
    CHECK(morrow_vm_resume(vm, UINT64_MAX, &kind, NULL, NULL, NULL) == MORROW_ERR_TRAP);

    CHECK_OK(morrow_vm_start(vm, instance, str_of("run"), NULL, 0, NULL, NULL));
    morrow_instance_free(instance);
    CHECK_OK(morrow_vm_set_recording(vm, false));
    CHECK_OK(morrow_vm_resume(vm, UINT64_MAX, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK_OK(morrow_vm_provide(vm, morrow_value_int(10), 7));
    CHECK_OK(morrow_vm_resume(vm, UINT64_MAX, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_DONE);
    check_recording(vm, program, "\"outcome\":{\"value\":42}");

    morrow_vm_free(vm);
    morrow_linker_free(deferred);
    morrow_linker_free(sync);
    morrow_program_free(program);
}

static void test_sealed_checkpoints(void) {
    const char *names[] = {"host", "plugin"};
    const char *texts[] = {
        "pub extern fn approve(order_id: String) -> Bool\n",
        "import host\n"
        "pub fn run(order_id: String) -> String {\n"
        "    if host.approve(order_id) { \"approved:\" + order_id } else { \"denied:\" + order_id }\n"
        "}\n",
    };
    const uint8_t key[] = "morrow-c-smoke-hmac-key";
    const uint8_t wrong_key[] = "wrong-hmac-key";
    morrow_program *program = compile_modules(names, texts, 2, "plugin");
    morrow_linker *linker = morrow_linker_new();
    morrow_instance *instance = NULL;
    morrow_vm *vm = morrow_vm_new();
    morrow_vm *thawed = morrow_vm_new();
    morrow_value *order_arg = string_value("ord-7");
    const morrow_value *args[1];
    morrow_buffer *mrck_buf = NULL;
    morrow_buffer *sealed_buf = NULL;
    morrow_buffer *opened_buf = NULL;
    morrow_bytes mrck;
    morrow_bytes sealed;
    morrow_bytes opened;
    morrow_str key_id = {NULL, 0};
    morrow_str workflow_id = {NULL, 0};
    morrow_str any_workflow = {NULL, 0};
    morrow_str call_name;
    const morrow_value *const *call_args = NULL;
    size_t call_argc = 0;
    uint64_t created_at_ms = 0;
    morrow_step_kind kind = MORROW_STEP_DONE;
    morrow_value *result = NULL;
    uint8_t *tampered = NULL;

    args[0] = order_arg;
    CHECK_OK(morrow_linker_defer(linker, str_of("host.approve")));
    CHECK_OK(morrow_linker_instantiate(linker, program, &instance));

    /* Run until the deferred approval call, snapshot MRCK, and seal to MRSE v1. */
    CHECK_OK(morrow_vm_start(vm, instance, str_of("run"), args, 1, &default_limits, NULL));
    CHECK_OK(morrow_vm_resume(vm, UINT64_MAX, &kind, NULL, NULL, NULL));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK_OK(morrow_vm_snapshot(vm, &mrck_buf));
    morrow_vm_cancel(vm);

    mrck = morrow_buffer_bytes(mrck_buf);
    CHECK(mrck.len > 48 && memcmp(mrck.ptr, "MRCK", 4) == 0);
    CHECK(morrow_checkpoint_seal(mrck.ptr, mrck.len, key, 0, str_of("k1"), str_of("wf-7"), 12345u,
                                 &sealed_buf) == MORROW_ERR_INVALID_ARG);
    CHECK(sealed_buf == NULL);
    CHECK_OK(morrow_checkpoint_seal(mrck.ptr, mrck.len, key, sizeof key - 1, str_of("k-2026"),
                                    str_of("wf-ord-7"), 1765357500000ULL, &sealed_buf));
    sealed = morrow_buffer_bytes(sealed_buf);
    CHECK(sealed.len > mrck.len && memcmp(sealed.ptr, "MRSE", 4) == 0);

    /* Inspect metadata before key lookup (borrowed views into sealed_bytes). */
    CHECK_OK(morrow_checkpoint_inspect_sealed(sealed.ptr, sealed.len, &key_id, &workflow_id,
                                              &created_at_ms));
    CHECK(str_eq(key_id, "k-2026"));
    CHECK(str_eq(workflow_id, "wf-ord-7"));
    CHECK(created_at_ms == 1765357500000ULL);

    /* Wrong key, workflow mismatch, truncation, and tampered payload are rejected. */
    CHECK(morrow_checkpoint_open(sealed.ptr, sealed.len, wrong_key, sizeof wrong_key - 1,
                                 str_of("wf-ord-7"), &opened_buf) == MORROW_ERR_CHECKPOINT);
    CHECK(opened_buf == NULL);
    CHECK(str_contains(morrow_last_error(), "authentication failed"));

    CHECK(morrow_checkpoint_open(sealed.ptr, sealed.len, key, sizeof key - 1, str_of("wf-other"),
                                 &opened_buf) == MORROW_ERR_CHECKPOINT);
    CHECK(opened_buf == NULL);
    CHECK(str_contains(morrow_last_error(), "workflow mismatch"));

    CHECK(morrow_checkpoint_open(sealed.ptr, sealed.len - 1, key, sizeof key - 1, any_workflow,
                                 &opened_buf) == MORROW_ERR_CHECKPOINT);
    CHECK(opened_buf == NULL);

    tampered = malloc(sealed.len);
    CHECK(tampered != NULL);
    if (tampered != NULL) {
        memcpy(tampered, sealed.ptr, sealed.len);
        tampered[sealed.len - 33] ^= 0x01;
        CHECK(morrow_checkpoint_open(tampered, sealed.len, key, sizeof key - 1, any_workflow,
                                     &opened_buf) == MORROW_ERR_CHECKPOINT);
        CHECK(opened_buf == NULL);
        CHECK(str_contains(morrow_last_error(), "authentication failed"));
        free(tampered);
    }

    /* Open with the right key + workflow ID and restore into a fresh VM. */
    CHECK_OK(morrow_checkpoint_open(sealed.ptr, sealed.len, key, sizeof key - 1, str_of("wf-ord-7"),
                                    &opened_buf));
    opened = morrow_buffer_bytes(opened_buf);
    CHECK(opened.len == mrck.len && memcmp(opened.ptr, mrck.ptr, mrck.len) == 0);

    CHECK_OK(morrow_vm_restore(thawed, instance, opened.ptr, opened.len, &default_limits, &kind));
    CHECK(kind == MORROW_STEP_HOST_CALL);
    CHECK_OK(morrow_vm_pending_call(thawed, &call_name, &call_args, &call_argc));
    CHECK(str_eq(call_name, "host.approve"));
    CHECK(call_argc == 1);
    CHECK_OK(morrow_vm_provide(thawed, morrow_value_bool(true), 0));
    CHECK_OK(morrow_vm_resume(thawed, UINT64_MAX, &kind, &result, NULL, NULL));
    CHECK(kind == MORROW_STEP_DONE);
    CHECK(canonical_eq(result, "\"approved:ord-7\""));

    morrow_value_free(result);
    morrow_buffer_free(opened_buf);
    morrow_buffer_free(sealed_buf);
    morrow_buffer_free(mrck_buf);
    morrow_value_free(order_arg);
    morrow_vm_free(thawed);
    morrow_vm_free(vm);
    morrow_instance_free(instance);
    morrow_linker_free(linker);
    morrow_program_free(program);
}

int main(void) {
    test_abi_and_layout();
    test_diagnostics();
    test_bytecode_roundtrip();
    test_host_callbacks();
    test_traps();
    test_values();
    test_stepped_slicing();
    test_deferred_host_calls();
    test_flight_recorder();
    test_sealed_checkpoints();
    if (failures != 0) {
        fprintf(stderr, "morrow C smoke test: %d check(s) failed\n", failures);
        return EXIT_FAILURE;
    }
    printf("morrow C smoke test: ok\n");
    return EXIT_SUCCESS;
}
