/*
 * Strict configuration smoke test. Needs a library built with the `config` feature:
 *
 *   cargo build -p morrow-ffi --features config
 *   cc -std=c99 -Wall -Wextra -Wpedantic -Werror -Ic/include c/tests/config.c \
 *       target/debug/libmorrow_ffi.a -lpthread -ldl -lm -o morrow_c_config
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "morrow.h"

static int failures = 0;

#define CHECK(cond)                                                             \
    do {                                                                        \
        if (!(cond)) {                                                          \
            fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, #cond); \
            failures++;                                                         \
        }                                                                       \
    } while (0)

static morrow_str S(const char *text) {
    morrow_str s;
    s.ptr = text;
    s.len = strlen(text);
    return s;
}

static morrow_config_layer layer(const char *name, const char *json) {
    morrow_config_layer l;
    l.name = S(name);
    l.json = S(json);
    return l;
}

/* True when the buffer's bytes contain NEEDLE. Frees the buffer. */
static int take_contains(morrow_buffer *buf, const char *needle) {
    morrow_bytes bytes = morrow_buffer_bytes(buf);
    size_t n = strlen(needle);
    int found = 0;
    size_t i;
    for (i = 0; !found && n <= bytes.len && i <= bytes.len - n; i++) {
        found = memcmp(bytes.ptr + i, needle, n) == 0;
    }
    morrow_buffer_free(buf);
    return found;
}

static const char *SOURCE =
    "type Port = Int where 0 < self && self < 65536\n"
    "pub record Web {\n"
    "    port: Port = 8080,\n"
    "    host: String = \"localhost\",\n"
    "}\n"
    "pub pure fn main(web: Web) -> Web { web }\n"
    "pub pure fn spin(n: Int) -> Int {\n"
    "    let mut i = 0\n"
    "    while i < n {\n"
    "        i += 1\n"
    "    }\n"
    "    i\n"
    "}\n"
    "pub extern fn host_read() -> Int\n"
    "pub fn impure() -> Int { host_read() }\n";

static void check_session(const morrow_config *config) {
    morrow_config_session *session = NULL;
    morrow_config_session *prog_session = NULL;
    morrow_program *program = NULL;
    morrow_config_cache_stats cstats;
    morrow_config_layer layers[2];
    morrow_config_layer spin_layer;
    morrow_limits limits;
    morrow_limits other_limits;
    morrow_limits tight;
    morrow_stats s1, s2, s3;
    morrow_buffer *text = NULL;
    morrow_buffer *error = NULL;
    morrow_value *val = NULL;
    morrow_value *arg = NULL;
    const morrow_value *argv[1];
    morrow_trap *trap = NULL;
    bool hit = false;
    int64_t n = 0;

    layers[0] = layer("base.json", "{\"web\":{\"port\":443}}");
    layers[1] = layer("local.json", "{\"web\":{\"host\":\"example.org\"}}");
    limits.fuel = 100000;
    limits.memory_bytes = 1u << 20;
    limits.call_depth = 64;

    CHECK(morrow_config_session_new(config, 2, MORROW_CONFIG_SESSION_DEFAULT_BYTES,
                                    &session) == MORROW_OK);
    CHECK(session != NULL);

    /* First call misses, second call with same layers and exact limits hits with identical stats. */
    CHECK(morrow_config_session_evaluate(session, S("main"), layers, 2, 0, &limits,
                                         MORROW_CONFIG_JSON, &text, NULL, &s1, &hit, NULL,
                                         &error) == MORROW_OK);
    CHECK(error == NULL);
    CHECK(!hit);
    CHECK(s1.fuel_used > 0);
    CHECK(take_contains(text, "\"port\":443"));

    text = NULL;
    CHECK(morrow_config_session_evaluate(session, S("main"), layers, 2, 0, &limits,
                                         MORROW_CONFIG_YAML, &text, NULL, &s2, &hit, NULL,
                                         &error) == MORROW_OK);
    CHECK(error == NULL);
    CHECK(hit);
    CHECK(s2.fuel_used == s1.fuel_used);
    CHECK(s2.mem_peak == s1.mem_peak);
    CHECK(take_contains(text, "port: 443"));

    /* Changing any limit misses the cache. */
    other_limits = limits;
    other_limits.call_depth = 32;
    text = NULL;
    CHECK(morrow_config_session_evaluate(session, S("main"), layers, 2, 0, &other_limits,
                                         MORROW_CONFIG_JSON, &text, NULL, &s3, &hit, NULL,
                                         NULL) == MORROW_OK);
    CHECK(!hit);
    CHECK(s3.fuel_used == s1.fuel_used);
    morrow_buffer_free(text);

    /* Impure export is refused and counted; traps are never cached. */
    CHECK(morrow_config_session_evaluate(session, S("impure"), NULL, 0, 0, NULL,
                                         MORROW_CONFIG_JSON, NULL, NULL, NULL, &hit, NULL,
                                         &error) == MORROW_ERR_CONFIG);
    CHECK(!hit);
    CHECK(take_contains(error, "\"kind\":\"impure_export\""));

    spin_layer = layer("spin", "{\"n\":500}");
    tight = limits;
    tight.fuel = 50;
    CHECK(morrow_config_session_evaluate(session, S("spin"), &spin_layer, 1, 0, &tight,
                                         MORROW_CONFIG_JSON, NULL, NULL, NULL, &hit, &trap,
                                         &error) == MORROW_ERR_TRAP);
    CHECK(!hit);
    CHECK(trap != NULL);
    CHECK(morrow_trap_kind_get(trap) == MORROW_TRAP_OUT_OF_FUEL);
    morrow_trap_free(trap);
    morrow_buffer_free(error);

    CHECK(morrow_config_session_stats(session, &cstats) == MORROW_OK);
    CHECK(cstats.hits == 1);
    CHECK(cstats.misses == 3);
    CHECK(cstats.refused == 1);
    CHECK(cstats.cached_results == 2);
    CHECK(cstats.retained_bytes > 0);

    /* Clearing drops cached entries while preserving cumulative counters. */
    morrow_config_session_clear(session);
    CHECK(morrow_config_session_stats(session, &cstats) == MORROW_OK);
    CHECK(cstats.cached_results == 0);
    CHECK(cstats.retained_bytes == 0);
    CHECK(cstats.hits == 1);

    CHECK(morrow_config_session_evaluate(session, S("main"), layers, 2, 0, &limits,
                                         MORROW_CONFIG_JSON, NULL, NULL, &s2, &hit, NULL,
                                         NULL) == MORROW_OK);
    CHECK(!hit);
    CHECK(s2.fuel_used == s1.fuel_used);
    morrow_config_session_free(session);

    /* Typed calls work on a session created from an ordinary morrow_program. */
    CHECK(morrow_config_program(config, &program) == MORROW_OK);
    CHECK(morrow_config_session_from_program(program, 2, MORROW_CONFIG_SESSION_DEFAULT_BYTES,
                                             &prog_session) == MORROW_OK);
    morrow_program_free(program);
    arg = morrow_value_int(10);
    argv[0] = arg;
    CHECK(morrow_config_session_call(prog_session, S("spin"), argv, 1, &limits,
                                     MORROW_CONFIG_JSON, NULL, &val, &s1, &hit, NULL,
                                     NULL) == MORROW_OK);
    CHECK(!hit);
    CHECK(morrow_value_as_int(val, &n) == MORROW_OK && n == 10);
    morrow_value_free(val);
    val = NULL;

    CHECK(morrow_config_session_call(prog_session, S("spin"), argv, 1, &limits,
                                     MORROW_CONFIG_JSON, NULL, &val, &s2, &hit, NULL,
                                     NULL) == MORROW_OK);
    CHECK(hit);
    CHECK(s2.fuel_used == s1.fuel_used && s2.mem_peak == s1.mem_peak);
    morrow_value_free(val);
    morrow_value_free(arg);
    morrow_config_session_free(prog_session);
}

int main(void) {
    morrow_sources *sources = morrow_sources_new();
    morrow_config *config = NULL;
    morrow_diagnostics *diags = NULL;
    morrow_buffer *text = NULL;
    morrow_buffer *error = NULL;
    morrow_buffer *json = NULL;
    morrow_stats stats;
    morrow_limits limits;
    morrow_config_layer layers[2];

    CHECK(morrow_sources_add(sources, S("app"), S(SOURCE)) == MORROW_OK);
    CHECK(morrow_config_compile(sources, S("app"), &config, &diags) == MORROW_OK);
    morrow_sources_free(sources);
    if (config == NULL) {
        morrow_diagnostics_free(diags);
        return 1;
    }

    layers[0] = layer("base.json", "{\"web\":{\"port\":443}}");
    layers[1] = layer("local.json", "{\"web\":{\"port\":444,\"host\":\"example.org\"}}");
    limits.fuel = 100000;
    limits.memory_bytes = 1u << 20;
    limits.call_depth = 64;

    CHECK(morrow_config_evaluate(config, S("main"), layers, 2, 0, &limits, MORROW_CONFIG_YAML,
                                 &text, NULL, &stats, NULL, &error) == MORROW_OK);
    CHECK(error == NULL);
    CHECK(stats.fuel_used > 0);
    CHECK(take_contains(text, "port: 444"));

    text = NULL;
    CHECK(morrow_config_evaluate(config, S("main"), layers, 2, MORROW_CONFIG_DENY_CONFLICTS,
                                 NULL, MORROW_CONFIG_JSON, &text, NULL, NULL, NULL,
                                 &error) == MORROW_ERR_CONFIG);
    CHECK(text == NULL);
    CHECK(morrow_last_error().len > 0);
    CHECK(take_contains(error, "\"previous_layer\":\"base.json\""));

    CHECK(morrow_config_explain_json(config, S("main"), layers, 2, 0, S("web.host"), &json,
                                     NULL) == MORROW_OK);
    CHECK(take_contains(json, "\"source\":\"local.json\",\"value\":\"example.org\""));

    json = NULL;
    CHECK(morrow_config_layer_effect_json(config, S("main"), layers, 2, 0, S("local.json"),
                                          NULL, &json, NULL) == MORROW_OK);
    CHECK(take_contains(json, "morrow-config-layer-effect"));
    CHECK(morrow_config_layer_effect_json(config, S("main"), layers, 2, 0, S("missing"),
                                          NULL, &json, &error) == MORROW_ERR_CONFIG);
    CHECK(json == NULL);
    CHECK(take_contains(error, "no supplied layer"));
    CHECK(morrow_config_input_schema_json(config, S("main"), &json) == MORROW_OK);
    CHECK(take_contains(json, "8080"));

    CHECK(morrow_config_output_schema_json(config, S("main"), &json) == MORROW_OK);
    CHECK(take_contains(json, "draft/2020-12"));
    check_session(config);

    morrow_config_free(config);
    if (failures == 0) {
        puts("config smoke: ok");
    }
    return failures == 0 ? 0 : 1;
}
