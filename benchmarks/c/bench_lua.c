/*
 * Lua engine harness, compiled twice by run.sh:
 *   Lua 5.5.1:  cc -O2 -I/usr/include          bench_lua.c -llua
 *   LuaJIT 2.1: cc -O2 -I/usr/include/luajit-2.1 -DBENCH_LUAJIT bench_lua.c -lluajit-5.1
 *
 * Same protocol as the Rust harness (src/lib.rs): 100 untimed warmup iterations, then
 * individually timed iterations on CLOCK_MONOTONIC; every iteration's output must equal
 * the first. Every script is precompiled once at startup (luaL_loadbuffer + lua_dump), and
 * the timed code loads the binary chunk, as a host shipping precompiled plugins would.
 *
 * Usage: bench_lua <scripts-dir>
 */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <lauxlib.h>
#include <lua.h>
#include <lualib.h>
#ifdef BENCH_LUAJIT
#include <luajit.h>
#define ENGINE "luajit"
#define ENGINE_VERSION LUAJIT_VERSION
#define SHA256_SCRIPT "sha256_luajit.lua"
#define lua_objlen_compat lua_objlen
#else
#define ENGINE "lua55"
#define ENGINE_VERSION LUA_RELEASE
#define SHA256_SCRIPT "sha256_lua55.lua"
#define lua_objlen_compat lua_rawlen
#endif

#define WARMUP 100
#define ITERS_FAST 2000
#define ITERS_HEAVY 500
#define MAX_BRANCHES 64
#define OUT_CAP 4096

static const char *COMPLETE_PREFIX = "f";
static const char *DEFAULT_BRANCH = "main";
static const lua_Integer SIEVE_N = 2000;
static const lua_Integer FIB_N = 22;

static const char *branches[MAX_BRANCHES];
static int branch_count = 0;
static char *config_json = NULL;

static void fail(const char *what, const char *detail) {
    fprintf(stderr, "benchmark failure: %s: %s\n", what, detail ? detail : "");
    exit(1);
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000u + (uint64_t)ts.tv_nsec;
}

static char *read_file(const char *dir, const char *name, size_t *len_out) {
    char path[4096];
    snprintf(path, sizeof path, "%s/%s", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) fail("open", path);
    fseek(f, 0, SEEK_END);
    long len = ftell(f);
    fseek(f, 0, SEEK_SET);
    char *buf = malloc((size_t)len + 1);
    if (!buf || fread(buf, 1, (size_t)len, f) != (size_t)len) fail("read", path);
    buf[len] = '\0';
    fclose(f);
    if (len_out) *len_out = (size_t)len;
    return buf;
}

/* ---- Precompiled chunks ------------------------------------------------------------ */

typedef struct {
    char *data;
    size_t len;
    size_t cap;
} Chunk;

static int chunk_writer(lua_State *L, const void *p, size_t sz, void *ud) {
    (void)L;
    Chunk *c = ud;
    if (c->len + sz > c->cap) {
        c->cap = (c->len + sz) * 2;
        c->data = realloc(c->data, c->cap);
        if (!c->data) return 1;
    }
    memcpy(c->data + c->len, p, sz);
    c->len += sz;
    return 0;
}

static Chunk precompile(const char *dir, const char *name) {
    size_t len = 0;
    char *src = read_file(dir, name, &len);
    lua_State *L = luaL_newstate();
    char chunkname[256];
    snprintf(chunkname, sizeof chunkname, "=%s", name);
    if (luaL_loadbuffer(L, src, len, chunkname) != 0) fail(name, lua_tostring(L, -1));
    Chunk c = {NULL, 0, 0};
#ifdef BENCH_LUAJIT
    int rc = lua_dump(L, chunk_writer, &c);
#else
    int rc = lua_dump(L, chunk_writer, &c, 0);
#endif
    if (rc != 0) fail("lua_dump", name);
    lua_close(L);
    free(src);
    return c;
}

/* ---- Sandboxed state ----------------------------------------------------------------- */

static int git_branches(lua_State *L) {
    lua_createtable(L, branch_count, 0);
    for (int i = 0; i < branch_count; i++) {
        lua_pushstring(L, branches[i]);
        lua_rawseti(L, -2, i + 1);
    }
    return 1;
}

static void nil_global(lua_State *L, const char *name) {
    lua_pushnil(L);
    lua_setglobal(L, name);
}

/* Fresh state with only base, string, table, and math (LuaJIT also gets `bit` for SHA-256
 * and its `jit` module, which switches the JIT compiler on, then hides `jit`). Filesystem
 * and code-loading entry points of the base library are removed. */
static lua_State *new_sandbox(void) {
    lua_State *L = luaL_newstate();
    if (!L) fail("luaL_newstate", "out of memory");
#ifdef BENCH_LUAJIT
    static const struct {
        const char *name;
        lua_CFunction open;
    } libs[] = {
        {"", luaopen_base},       {LUA_STRLIBNAME, luaopen_string}, {LUA_TABLIBNAME, luaopen_table},
        {LUA_MATHLIBNAME, luaopen_math}, {LUA_BITLIBNAME, luaopen_bit}, {LUA_JITLIBNAME, luaopen_jit},
    };
    for (size_t i = 0; i < sizeof libs / sizeof libs[0]; i++) {
        lua_pushcfunction(L, libs[i].open);
        lua_pushstring(L, libs[i].name);
        lua_call(L, 1, 0);
    }
    nil_global(L, "jit");
    nil_global(L, "loadstring");
#else
    luaL_openselectedlibs(L, LUA_GLIBK | LUA_STRLIBK | LUA_TABLIBK | LUA_MATHLIBK, 0);
#endif
    nil_global(L, "dofile");
    nil_global(L, "loadfile");
    nil_global(L, "load");
    return L;
}

static void run_chunk(lua_State *L, const Chunk *c, const char *name) {
    if (luaL_loadbuffer(L, c->data, c->len, name) != 0) fail(name, lua_tostring(L, -1));
    if (lua_pcall(L, 0, 0, 0) != 0) fail(name, lua_tostring(L, -1));
}

/* ---- Results ------------------------------------------------------------------------- */

/* Copy the value on top of the stack out of the VM (number, string, or list of strings
 * joined by commas), as a host consuming the result must, and pop it. */
static void take_result(lua_State *L, char *out) {
    size_t used = 0;
    if (lua_type(L, -1) == LUA_TTABLE) {
        size_t n = lua_objlen_compat(L, -1);
        for (size_t i = 1; i <= n; i++) {
            lua_rawgeti(L, -1, (int)i);
            size_t len = 0;
            const char *s = lua_tolstring(L, -1, &len);
            if (!s || used + len + 2 > OUT_CAP) fail("result", "bad list element");
            if (i > 1) out[used++] = ',';
            memcpy(out + used, s, len);
            used += len;
            lua_pop(L, 1);
        }
        out[used] = '\0';
    } else if (lua_type(L, -1) == LUA_TNUMBER) {
#ifdef BENCH_LUAJIT
        snprintf(out, OUT_CAP, "%.0f", (double)lua_tonumber(L, -1));
#else
        snprintf(out, OUT_CAP, LUA_INTEGER_FMT, lua_tointeger(L, -1));
#endif
    } else {
        size_t len = 0;
        const char *s = lua_tolstring(L, -1, &len);
        if (!s || len + 1 > OUT_CAP) fail("result", "not a string");
        memcpy(out, s, len);
        out[len] = '\0';
    }
    lua_pop(L, 1);
}

/* ---- Measurement --------------------------------------------------------------------- */

typedef void (*Op)(void *ctx, char *out);

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

/* Nearest-rank percentile, matching src/lib.rs. */
static double percentile_us(const uint64_t *sorted, size_t n, size_t pct) {
    size_t rank = (pct * n + 99) / 100;
    if (rank < 1) rank = 1;
    return (double)sorted[rank - 1] / 1000.0;
}

static int first_sample = 1;

static void print_json_string(const char *s) {
    putchar('"');
    for (; *s; s++) {
        if (*s == '"' || *s == '\\') putchar('\\');
        putchar(*s);
    }
    putchar('"');
}

static void measure(const char *workload, size_t iterations, Op op, void *ctx) {
    static char out[OUT_CAP], first[OUT_CAP];
    for (int i = 0; i < WARMUP; i++) op(ctx, out);
    uint64_t *times = malloc(iterations * sizeof *times);
    if (!times) fail("malloc", workload);
    for (size_t i = 0; i < iterations; i++) {
        uint64_t start = now_ns();
        op(ctx, out);
        times[i] = now_ns() - start;
        if (i == 0) {
            memcpy(first, out, OUT_CAP);
        } else if (strcmp(first, out) != 0) {
            fail(workload, "output changed between iterations");
        }
    }
    uint64_t total = 0;
    for (size_t i = 0; i < iterations; i++) total += times[i];
    qsort(times, iterations, sizeof *times, cmp_u64);
    printf("%s{\"workload\":\"%s\",\"variant\":\"%s\",\"warmup\":%d,\"iterations\":%zu,"
           "\"p50_us\":%.3f,\"p95_us\":%.3f,\"min_us\":%.3f,\"mean_us\":%.3f,\"output\":",
           first_sample ? "" : ",", workload, ENGINE, WARMUP, iterations,
           percentile_us(times, iterations, 50), percentile_us(times, iterations, 95),
           (double)times[0] / 1000.0, (double)total / 1000.0 / (double)iterations);
    print_json_string(first);
    putchar('}');
    first_sample = 0;
    free(times);
}

/* ---- Workloads ----------------------------------------------------------------------- */

static void op_cold_vm_new(void *ctx, char *out) {
    (void)ctx;
    lua_State *L = new_sandbox();
    lua_close(L);
    strcpy(out, "ok");
}

static void push_complete_call(lua_State *L) {
    lua_getglobal(L, "complete");
    lua_pushstring(L, COMPLETE_PREFIX);
    lua_pushstring(L, DEFAULT_BRANCH);
    if (lua_pcall(L, 2, 1, 0) != 0) fail("complete", lua_tostring(L, -1));
}

static void op_cold_plugin_call(void *ctx, char *out) {
    const Chunk *completer = ctx;
    lua_State *L = new_sandbox();
    lua_register(L, "git_branches", git_branches);
    run_chunk(L, completer, "=completer");
    push_complete_call(L);
    take_result(L, out);
    lua_close(L);
}

static void op_warm_complete(void *ctx, char *out) {
    lua_State *L = ctx;
    push_complete_call(L);
    take_result(L, out);
}

static void op_warm_digest(void *ctx, char *out) {
    lua_State *L = ctx;
    lua_getglobal(L, "digest");
    lua_pushstring(L, config_json);
    if (lua_pcall(L, 1, 1, 0) != 0) fail("digest", lua_tostring(L, -1));
    take_result(L, out);
}

static void op_warm_sieve(void *ctx, char *out) {
    lua_State *L = ctx;
    lua_getglobal(L, "sieve");
    lua_pushinteger(L, SIEVE_N);
    if (lua_pcall(L, 1, 1, 0) != 0) fail("sieve", lua_tostring(L, -1));
    take_result(L, out);
}

static void op_warm_fib(void *ctx, char *out) {
    lua_State *L = ctx;
    lua_getglobal(L, "fib");
    lua_pushinteger(L, FIB_N);
    if (lua_pcall(L, 1, 1, 0) != 0) fail("fib", lua_tostring(L, -1));
    take_result(L, out);
}

static lua_State *warm_state(const Chunk *a, const Chunk *b) {
    lua_State *L = new_sandbox();
    lua_register(L, "git_branches", git_branches);
    run_chunk(L, a, "=script");
    if (b) run_chunk(L, b, "=script2");
    return L;
}

int main(int argc, char **argv) {
    if (argc != 2) fail("usage", "bench_lua <scripts-dir>");
    const char *dir = argv[1];

    char *branch_text = read_file(dir, "branches.txt", NULL);
    for (char *line = strtok(branch_text, "\n"); line && branch_count < MAX_BRANCHES;
         line = strtok(NULL, "\n")) {
        if (*line) branches[branch_count++] = line;
    }
    config_json = read_file(dir, "config.json", NULL);

    Chunk completer = precompile(dir, "completer.lua");
    Chunk sieve = precompile(dir, "sieve.lua");
    Chunk fib = precompile(dir, "fib.lua");
    Chunk sha = precompile(dir, SHA256_SCRIPT);
    Chunk digest = precompile(dir, "json_digest.lua");

    printf("{\"engine\":\"%s\",\"engine_version\":\"%s\",\"samples\":[", ENGINE, ENGINE_VERSION);

    measure("cold_vm_new", ITERS_FAST, op_cold_vm_new, NULL);
    measure("cold_plugin_call", ITERS_HEAVY, op_cold_plugin_call, &completer);

    lua_State *L = warm_state(&completer, NULL);
    measure("warm_completer_50", ITERS_FAST, op_warm_complete, L);
    lua_close(L);

    L = warm_state(&sha, &digest);
    measure("warm_json_digest", ITERS_HEAVY, op_warm_digest, L);
    lua_close(L);

    L = warm_state(&sieve, NULL);
    measure("warm_sieve_2000", ITERS_FAST, op_warm_sieve, L);
    lua_close(L);

    L = warm_state(&fib, NULL);
    measure("warm_fib_22", ITERS_HEAVY, op_warm_fib, L);
    lua_close(L);

    printf("]}\n");
    return 0;
}
