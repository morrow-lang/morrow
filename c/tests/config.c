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
    "pub pure fn main(web: Web) -> Web { web }\n";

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

    morrow_config_free(config);
    if (failures == 0) {
        puts("config smoke: ok");
    }
    return failures == 0 ? 0 : 1;
}
