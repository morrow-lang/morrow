// Smoke test for the Morrow C++20 binding.
//
// Build and run from the repository root after `cargo build -p morrow-ffi`:
//
//   g++ -std=c++20 -Wall -Wextra -Wpedantic -Werror -fno-exceptions -fno-rtti
//       -Ic/include -Icpp/include cpp/tests/smoke.cpp target/debug/libmorrow_ffi.a
//       -lpthread -ldl -lm -o /tmp/morrow_cpp_gcc && /tmp/morrow_cpp_gcc
//
// (one command line; clang++ works the same way)

#include "morrow.hpp"

#include <cstdio>
#include <limits>
#include <string>
#include <string_view>
#include <vector>

namespace {

int failures = 0;

#define CHECK(cond)                                                                    \
    do {                                                                               \
        if (!(cond)) {                                                                 \
            std::fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                                \
        }                                                                              \
    } while (0)

// Unwraps a Result or reports the error and returns from the test.
#define TRY(var, expr)                                                                      \
    auto var##_result = (expr);                                                             \
    if (!var##_result) {                                                                    \
        std::fprintf(stderr, "%s:%d: %s failed: %s\n", __FILE__, __LINE__, #expr,          \
                     var##_result.error().message.c_str());                                 \
        ++failures;                                                                         \
        return;                                                                             \
    }                                                                                       \
    auto var = std::move(var##_result).value()

#define CHECK_OK(expr)                                                                      \
    do {                                                                                    \
        auto check_ok_result = (expr);                                                      \
        if (!check_ok_result) {                                                             \
            std::fprintf(stderr, "%s:%d: %s failed: %s\n", __FILE__, __LINE__, #expr,      \
                         check_ok_result.error().message.c_str());                          \
            ++failures;                                                                     \
        }                                                                                   \
    } while (0)

bool contains(std::string_view haystack, std::string_view needle) {
    return haystack.find(needle) != std::string_view::npos;
}

template <class T>
morrow_status status_of(const morrow::Result<T> &r) {
    return r ? MORROW_OK : r.error().status;
}

bool canonical_is(morrow::ValueRef v, std::string_view expected) {
    auto text = v.canonical();
    if (!text) {
        return false;
    }
    if (*text != expected) {
        std::fprintf(stderr, "canonical mismatch:\n  got:      %s\n  expected: %.*s\n", text->c_str(),
                     static_cast<int>(expected.size()), expected.data());
        return false;
    }
    return true;
}

morrow::Result<morrow::Program> compile(std::vector<std::pair<std::string_view, std::string_view>> modules,
                                        std::string_view root) {
    morrow::SourceSet sources;
    for (const auto &[name, text] : modules) {
        if (auto r = sources.add(name, text); !r) {
            return std::move(r).error();
        }
    }
    return sources.compile(root);
}

// A linker that defers every extern of kHostIface without callables.
morrow::Linker deferring_linker() {
    morrow::Linker linker;
    for (std::string_view name : {"host.lookup", "host.log", "host.fail"}) {
        if (!linker.defer(name)) {
            ++failures;
        }
    }
    return linker;
}

morrow::Value str(std::string_view s) {
    auto v = morrow::Value::string(s);
    return v ? std::move(v).value() : morrow::Value::unit();
}

constexpr std::string_view kHostIface =
    "pub extern fn lookup(key: String) -> Int\n"
    "pub extern fn log(msg: String) -> Unit\n"
    "pub extern fn fail(msg: String) -> Int\n";

constexpr std::string_view kPlugin =
    "import host\n"
    "\n"
    "pub fn sum(a: String, b: String) -> Int {\n"
    "    host.log(a)\n"
    "    host.lookup(a) + host.lookup(b)\n"
    "}\n"
    "\n"
    "pub fn explode(msg: String) -> Int {\n"
    "    host.fail(msg)\n"
    "}\n"
    "\n"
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
    "}\n";

void test_abi_version() {
    CHECK(morrow::abi_version() == morrow::kAbiVersion);
    CHECK(morrow::kAbiVersion == 1u);
}

void test_compile_diagnostics() {
    morrow::SourceSet sources;
    CHECK_OK(sources.add("main", "pub fn main() -> Int {\n    false\n}\n"));
    CHECK(status_of(sources.add("bad", "\xff")) == MORROW_ERR_UTF8);
    auto result = sources.compile("main");
    CHECK(!result);
    if (!result) {
        CHECK(result.error().status == MORROW_ERR_COMPILE);
        CHECK(contains(result.error().message, "\"ok\":false"));
        CHECK(contains(result.error().message, "\"line\":2"));
    }
}

void test_bytecode_roundtrip() {
    TRY(program, compile({{"main", "pub fn main() -> Int {\n    6 * 7\n}\n"}}, "main"));
    TRY(image, program.encode());
    CHECK(!image.empty());

    auto truncated = morrow::Program::load(std::span<const std::uint8_t>(image.data(), image.size() / 2));
    CHECK(status_of(truncated) == MORROW_ERR_BAD_BYTECODE);

    TRY(reloaded, morrow::Program::load(image));
    CHECK(reloaded.logical_size() > 0);
    morrow::Linker linker;
    TRY(instance, linker.instantiate(reloaded));
    morrow::Vm vm;
    TRY(outcome, vm.call(instance, "main"));
    CHECK(outcome.value.ref().as_int().value() == 42);
    CHECK(status_of(vm.call(instance, "missing")) == MORROW_ERR_NOT_FOUND);
}

void test_value_roundtrip() {
    constexpr std::string_view src =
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
        "    ids: Map<Int, String>,\n"
        "    names: Map<String, Int>,\n"
        "    origin: Point,\n"
        "    shape: Shape,\n"
        "    maybe: Option<Int>,\n"
        "    nothing: Option<Unit>,\n"
        "}\n"
        "\n"
        "pub fn echo(a: All) -> All {\n"
        "    a\n"
        "}\n";
    constexpr std::string_view expected =
        "All((), true, -9, 2.5, \"c++\", [\"a\", \"b\"], [1: \"one\", 7: \"seven\"], "
        "[\"x\": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None)";

    TRY(program, compile({{"main", src}}, "main"));
    morrow::Linker linker;
    TRY(instance, linker.instantiate(program));
    morrow::Vm vm;

    CHECK(status_of(morrow::Value::floating(std::numeric_limits<double>::infinity())) == MORROW_ERR_NON_FINITE);
    CHECK(status_of(morrow::Value::floating(std::numeric_limits<double>::quiet_NaN())) == MORROW_ERR_NON_FINITE);

    morrow::Value tags = morrow::Value::list();
    CHECK_OK(tags.push(str("a")));
    CHECK_OK(tags.push(str("b")));
    morrow::Value ids = morrow::Value::map();
    CHECK_OK(ids.insert(7, str("seven")));
    CHECK_OK(ids.insert(1, str("one")));
    CHECK(status_of(ids.insert("x", morrow::Value::unit())) == MORROW_ERR_TYPE);
    morrow::Value names = morrow::Value::map();
    CHECK_OK(names.insert("x", morrow::Value::integer(1)));

    std::vector<morrow::Value> point_fields;
    point_fields.push_back(morrow::Value::integer(1));
    point_fields.push_back(morrow::Value::floating(0.5).value());
    TRY(point, morrow::Value::record("Point", std::move(point_fields)));
    std::vector<morrow::Value> circle_fields;
    circle_fields.push_back(morrow::Value::floating(1.5).value());
    TRY(circle, morrow::Value::variant("Shape", "Circle", std::move(circle_fields)));
    TRY(some, morrow::Value::some(morrow::Value::integer(3)));
    TRY(none, morrow::Value::none());

    std::vector<morrow::Value> fields;
    fields.push_back(morrow::Value::unit());
    fields.push_back(morrow::Value::boolean(true));
    fields.push_back(morrow::Value::integer(-9));
    fields.push_back(morrow::Value::floating(2.5).value());
    fields.push_back(str("c++"));
    fields.push_back(std::move(tags));
    fields.push_back(std::move(ids));
    fields.push_back(std::move(names));
    fields.push_back(std::move(point));
    fields.push_back(std::move(circle));
    fields.push_back(std::move(some));
    fields.push_back(std::move(none));
    TRY(all, morrow::Value::record("All", std::move(fields)));
    CHECK(canonical_is(all.ref(), expected));

    TRY(copy, all.ref().clone());
    CHECK(canonical_is(copy.ref(), expected));

    morrow::ValueRef args[] = {all.ref()};
    TRY(outcome, vm.call(instance, "echo", args));
    morrow::ValueRef r = outcome.value.ref();
    CHECK(canonical_is(r, expected));
    CHECK(r.kind() == MORROW_VAL_RECORD);
    CHECK(r.type_name().value() == "All");
    CHECK(r.len() == 12);
    CHECK(r.field(0)->kind() == MORROW_VAL_UNIT);
    CHECK(r.field(1)->as_bool().value() == true);
    CHECK(r.field(2)->as_int().value() == -9);
    CHECK(r.field(3)->as_float().value() == 2.5);
    CHECK(r.field(4)->as_str().value() == "c++");
    CHECK(r.field(5)->at(1)->as_str().value() == "b");
    CHECK(!r.field(5)->at(2).has_value());
    auto entry = r.field(6)->map_entry(1);
    CHECK(entry.ok());
    if (entry) {
        CHECK(std::get<std::int64_t>(entry->key) == 7);
        CHECK(entry->value.as_str().value() == "seven");
    }
    CHECK(status_of(r.field(6)->map_entry(2)) == MORROW_ERR_NOT_FOUND);
    auto str_entry = r.field(7)->map_entry(0);
    CHECK(str_entry.ok() && std::get<std::string>(str_entry->key) == "x");
    CHECK(r.field(8)->type_name().value() == "Point");
    CHECK(r.field(9)->variant_name().value() == "Circle");
    CHECK(r.field(10)->variant_name().value() == "Some");
    CHECK(r.field(10)->field(0)->as_int().value() == 3);
    CHECK(r.field(11)->kind() == MORROW_VAL_VARIANT);
    CHECK(r.field(11)->variant_name().value() == "None");
    CHECK(status_of(r.field(2)->as_str()) == MORROW_ERR_TYPE);
    CHECK(!r.field(12).has_value());
}

void test_deferred_host_calls() {
    TRY(program, compile({{"host", kHostIface}, {"plugin", kPlugin}}, "plugin"));

    morrow::Linker linker;
    CHECK(status_of(linker.instantiate(program)) == MORROW_ERR_LINK);

    int lookups = 0;
    std::vector<std::string> logged;
    CHECK_OK(linker.bind("host.lookup", [&](std::span<const morrow::ValueRef> args) -> morrow::Result<morrow::Value> {
        ++lookups;
        auto key = args[0].as_str();
        if (!key) {
            return std::move(key).error();
        }
        return morrow::Value::integer(*key == "a" ? 10 : 32);
    }));
    CHECK_OK(linker.bind("host.log", [&](std::span<const morrow::ValueRef> args) -> morrow::Result<morrow::Value> {
        logged.emplace_back(args[0].as_str().value());
        return morrow::Value::unit();
    }));
    CHECK_OK(linker.bind("host.fail", [](std::span<const morrow::ValueRef> args) -> morrow::Result<morrow::Value> {
        return morrow::host_error(std::string(args[0].as_str().value()));
    }));
    CHECK(status_of(linker.bind("host.fail", [](std::span<const morrow::ValueRef>) -> morrow::Result<morrow::Value> {
              return morrow::Value::integer(0);
          })) == MORROW_ERR_LINK);
    CHECK(status_of(linker.bind("host.null", morrow::HostFn{})) == MORROW_ERR_INVALID_ARG);

    TRY(instance, linker.instantiate(program));
    morrow::Vm vm;

    morrow::Value a = str("a");
    morrow::Value b = str("b");
    morrow::ValueRef args[] = {a.ref(), b.ref()};
    TRY(outcome, vm.call(instance, "sum", args));
    CHECK(outcome.value.ref().as_int().value() == 42);
    CHECK(lookups == 2);
    CHECK(logged.size() == 1 && logged[0] == "a");

    // A host error becomes a HostError trap.
    morrow::Value msg = str("disk on fire");
    morrow::ValueRef fail_args[] = {msg.ref()};
    auto failed = vm.call(instance, "explode", fail_args);
    CHECK(!failed);
    if (!failed) {
        CHECK(failed.error().status == MORROW_ERR_TRAP);
        CHECK(failed.error().trap.has_value());
        CHECK(failed.error().trap->kind == MORROW_TRAP_HOST_ERROR);
        CHECK(failed.error().trap->message == "disk on fire");
        CHECK(contains(failed.error().trap->json, "\"trap\":\"HostError\""));
    }

    // The VM is idle and reusable after a trapped call.
    TRY(again, vm.call(instance, "sum", args));
    CHECK(again.value.ref().as_int().value() == 42);

    // A reply of the wrong type traps with HostTypeMismatch.
    morrow::Linker bad_linker;
    CHECK_OK(bad_linker.bind("host.lookup", [](std::span<const morrow::ValueRef>) -> morrow::Result<morrow::Value> {
        return morrow::Value::boolean(true);
    }));
    CHECK_OK(bad_linker.bind("host.log", [](std::span<const morrow::ValueRef>) -> morrow::Result<morrow::Value> {
        return morrow::Value::unit();
    }));
    CHECK_OK(bad_linker.defer("host.fail"));
    TRY(bad_instance, bad_linker.instantiate(program));
    auto mismatch = vm.call(bad_instance, "sum", args);
    CHECK(!mismatch && mismatch.error().trap && mismatch.error().trap->kind == MORROW_TRAP_HOST_TYPE_MISMATCH);

    // An extern deferred without a callable fails its call.
    auto unbound = vm.call(bad_instance, "explode", fail_args);
    CHECK(!unbound && unbound.error().trap && unbound.error().trap->kind == MORROW_TRAP_HOST_ERROR);
    CHECK(!unbound && contains(unbound.error().message, "no host function bound for host.fail"));
}

void test_raw_stepped_api() {
    TRY(program, compile({{"host", kHostIface}, {"plugin", kPlugin}}, "plugin"));
    morrow::Linker linker;
    CHECK_OK(linker.defer("host.lookup"));
    CHECK_OK(linker.defer("host.log"));
    CHECK_OK(linker.defer("host.fail"));
    CHECK(status_of(linker.defer("host.log")) == MORROW_ERR_LINK);
    TRY(instance, linker.instantiate(program));
    morrow::Vm vm;

    morrow::Value a = str("a");
    morrow::Value b = str("b");
    morrow::ValueRef args[] = {a.ref(), b.ref()};
    CHECK_OK(vm.start(instance, "sum", args));
    CHECK(status_of(vm.start(instance, "sum", args)) == MORROW_ERR_REENTRANT);

    int host_calls = 0;
    std::int64_t total = 0;
    for (;;) {
        TRY(step, vm.resume(1000));
        if (auto *done = std::get_if<morrow::StepDone>(&step)) {
            total = done->value.ref().as_int().value();
            break;
        }
        if (auto *call = std::get_if<morrow::StepHostCall>(&step)) {
            ++host_calls;
            CHECK(call->args.size() == 1);
            if (call->name == "host.log") {
                CHECK_OK(vm.provide(morrow::Value::unit()));
            } else {
                CHECK(call->name == "host.lookup");
                CHECK(status_of(vm.resume(1)) == MORROW_ERR_INVALID_ARG);
                bool is_a = call->args[0].ref().as_str().value() == "a";
                CHECK_OK(vm.provide(morrow::Value::integer(is_a ? 10 : 32)));
            }
        }
    }
    CHECK(host_calls == 3);
    CHECK(total == 42);

    // provide_error ends the run; the next resume reports the trap.
    CHECK_OK(vm.start(instance, "sum", args));
    TRY(first, vm.resume(morrow::kUnlimitedSlice));
    CHECK(std::holds_alternative<morrow::StepHostCall>(first));
    CHECK(status_of(vm.provide_error("log is full")) == MORROW_ERR_TRAP);
    auto trapped = vm.resume(1);
    CHECK(!trapped && trapped.error().trap && trapped.error().trap->kind == MORROW_TRAP_HOST_ERROR);
    CHECK(!trapped && trapped.error().trap->message == "log is full");

    // Cancel drops a pending call; the VM is idle afterwards.
    CHECK_OK(vm.start(instance, "sum", args));
    TRY(pending, vm.resume(morrow::kUnlimitedSlice));
    CHECK(std::holds_alternative<morrow::StepHostCall>(pending));
    TRY(copy, vm.pending_call());
    CHECK(copy.name == "host.log");
    vm.cancel();
    CHECK(status_of(vm.pending_call()) == MORROW_ERR_INVALID_ARG);
    CHECK(status_of(vm.resume(1)) == MORROW_ERR_INVALID_ARG);
}

void test_slicing_parity_and_cancel() {
    TRY(program, compile({{"host", kHostIface}, {"plugin", kPlugin}}, "plugin"));
    morrow::Linker linker = deferring_linker();
    TRY(instance, linker.instantiate(program));
    morrow::Vm vm;

    morrow::Value n = morrow::Value::integer(250);
    morrow::ValueRef args[] = {n.ref()};
    morrow::Limits limits;
    TRY(blocking, vm.call(instance, "spin", args, limits));

    CHECK_OK(vm.start(instance, "spin", args, limits));
    int slices = 0;
    std::optional<morrow::StepDone> done;
    while (!done) {
        ++slices;
        TRY(step, vm.resume(40));
        if (auto *d = std::get_if<morrow::StepDone>(&step)) {
            done = std::move(*d);
        } else {
            CHECK(std::holds_alternative<morrow::StepYielded>(step));
        }
    }
    CHECK(slices > 5);
    CHECK(done->value.ref().as_int().value() == 250);
    CHECK(done->stats.fuel_used == blocking.stats.fuel_used);
    CHECK(done->stats.mem_peak == blocking.stats.mem_peak);

    // The sliced high-level call matches too.
    TRY(sliced, vm.call(instance, "spin", args, limits, 40));
    CHECK(sliced.stats.fuel_used == blocking.stats.fuel_used);

    // Cancel mid-run; the VM is reusable afterwards.
    CHECK_OK(vm.start(instance, "spin", args));
    TRY(first, vm.resume(5));
    CHECK(std::holds_alternative<morrow::StepYielded>(first));
    vm.cancel();
    CHECK(status_of(vm.resume(5)) == MORROW_ERR_INVALID_ARG);
    TRY(after, vm.call(instance, "spin", args));
    CHECK(after.value.ref().as_int().value() == 250);
}

void test_resource_traps() {
    TRY(program, compile({{"host", kHostIface}, {"plugin", kPlugin}}, "plugin"));
    morrow::Linker linker = deferring_linker();
    TRY(instance, linker.instantiate(program));
    morrow::Vm vm;
    morrow::Value n = morrow::Value::integer(300);
    morrow::ValueRef args[] = {n.ref()};

    TRY(ok, vm.call(instance, "spin", args, morrow::Limits{}));
    morrow::Limits limits;
    limits.fuel = ok.stats.fuel_used - 1;
    auto fuel_trap = vm.call(instance, "spin", args, limits);
    CHECK(!fuel_trap && fuel_trap.error().trap);
    if (!fuel_trap && fuel_trap.error().trap) {
        CHECK(fuel_trap.error().trap->kind == MORROW_TRAP_OUT_OF_FUEL);
        CHECK(fuel_trap.error().trap->stats.fuel_used == ok.stats.fuel_used - 1);
        CHECK(contains(fuel_trap.error().trap->json, "\"trap\":\"OutOfFuel\""));
    }

    TRY(grown, vm.call(instance, "grow", args, morrow::Limits{}));
    CHECK(grown.value.ref().len() == 300);
    limits = morrow::Limits{};
    limits.memory_bytes = grown.stats.mem_peak - 1;
    auto mem_trap = vm.call(instance, "grow", args, limits);
    CHECK(!mem_trap && mem_trap.error().trap && mem_trap.error().trap->kind == MORROW_TRAP_OUT_OF_MEMORY);
}

void test_schema_and_reaches() {
    TRY(program, compile({{"host", kHostIface}, {"plugin", kPlugin}}, "plugin"));
    TRY(reaches, program.export_reaches_json("sum"));
    CHECK(reaches == "[\"host.log\",\"host.lookup\"]");
    TRY(none, program.export_reaches_json("spin"));
    CHECK(none == "[]");
    CHECK(status_of(program.export_reaches_json("missing")) == MORROW_ERR_NOT_FOUND);

    TRY(schema, program.schema_json());
    CHECK(contains(schema, "\"schema_version\":1"));
    CHECK(contains(schema, "{\"name\":\"host.lookup\",\"params\":[\"String\"],\"returns\":\"Int\"}"));
    CHECK(contains(schema, "\"may_call\":[\"host.log\",\"host.lookup\"],\"name\":\"sum\""));
}

void test_record_and_replay() {
    TRY(program, compile({{"host", kHostIface}, {"plugin", kPlugin}}, "plugin"));
    morrow::Linker linker;
    CHECK(static_cast<bool>(linker.bind(
        "host.log", [](std::span<const morrow::ValueRef>) -> morrow::Result<morrow::Value> {
            return morrow::Value::unit();
        })));
    CHECK(static_cast<bool>(linker.bind(
        "host.lookup", [](std::span<const morrow::ValueRef> args) -> morrow::Result<morrow::Value> {
            auto key = args[0].as_str();
            return morrow::Value::integer(key && *key == "a" ? 10 : 32);
        })));
    CHECK(static_cast<bool>(linker.defer("host.fail")));
    TRY(instance, linker.instantiate(program));

    morrow::Vm vm;
    CHECK(status_of(vm.take_transcript_json()) == MORROW_ERR_NOT_FOUND);
    CHECK(static_cast<bool>(vm.set_recording(true)));
    TRY(a, morrow::Value::string("a"));
    TRY(b, morrow::Value::string("b"));
    const std::array<morrow::ValueRef, 2> args{a.ref(), b.ref()};
    TRY(out, vm.call(instance, "sum", args));
    TRY(sum_val, out.value.ref().as_int());
    CHECK(sum_val == 42);
    TRY(transcript, vm.take_transcript_json());
    CHECK(contains(transcript, "\"export\":\"sum\""));
    CHECK(status_of(vm.take_transcript_json()) == MORROW_ERR_NOT_FOUND);
    TRY(report, program.replay_json(transcript));
    CHECK(contains(report, "\"ok\":true"));
}

} // namespace

int main() {
    test_abi_version();
    test_compile_diagnostics();
    test_bytecode_roundtrip();
    test_value_roundtrip();
    test_deferred_host_calls();
    test_raw_stepped_api();
    test_slicing_parity_and_cancel();
    test_resource_traps();
    test_schema_and_reaches();
    test_record_and_replay();
    if (failures != 0) {
        std::fprintf(stderr, "%d check(s) failed\n", failures);
        return 1;
    }
    std::puts("morrow c++ smoke: ok");
    return 0;
}
