// Morrow C++20 binding: a header-only wrapper around the C99 ABI in
// c/include/morrow.h (ABI version 1).
//
// - No exceptions and no RTTI: every fallible operation returns
//   morrow::Result<T>, which holds either a value or a morrow::Error.
// - Handles are move-only RAII types that free their C handle on destruction.
// - Host functions never cross the C boundary as function pointers. Linker::bind
//   stores the C++ callable and declares the extern with morrow_linker_defer;
//   Vm::call drives the stepped ABI (start, resume, pending call, provide) and
//   dispatches each deferred call to the bound callable.
//
// Handles are not thread-safe. Use one Vm per thread.

#ifndef MORROW_HPP
#define MORROW_HPP

#include "morrow.h"

#include <cstddef>
#include <cstdint>
#include <functional>
#include <limits>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <unordered_map>
#include <utility>
#include <variant>
#include <vector>

namespace morrow {

// The ABI version this header was written against.
inline constexpr std::uint32_t kAbiVersion = MORROW_ABI_VERSION;

// The ABI version of the linked library.
inline std::uint32_t abi_version() noexcept { return morrow_abi_version(); }

// ---------------------------------------------------------------------------
// Errors and results
// ---------------------------------------------------------------------------

struct Stats {
    std::uint64_t fuel_used = 0;
    std::uint64_t mem_peak = 0;
};

struct Limits {
    std::uint64_t fuel = 100'000;
    std::uint64_t memory_bytes = 1024 * 1024;
    std::uint32_t call_depth = 64;
};

struct TrapInfo {
    morrow_trap_kind kind = MORROW_TRAP_NONE;
    std::string message;
    std::string json;
    Stats stats;
};

// A failed operation. For MORROW_ERR_COMPILE, `message` holds the diagnostics
// JSON. For MORROW_ERR_TRAP reported by a run, `trap` is set.
struct Error {
    morrow_status status = MORROW_ERR_INTERNAL;
    std::string message;
    std::optional<TrapInfo> trap;
};

inline const char *status_name(morrow_status status) noexcept {
    switch (status) {
    case MORROW_OK: return "ok";
    case MORROW_ERR_INVALID_ARG: return "invalid argument";
    case MORROW_ERR_COMPILE: return "compile error";
    case MORROW_ERR_LINK: return "link error";
    case MORROW_ERR_TRAP: return "trap";
    case MORROW_ERR_TYPE: return "type mismatch";
    case MORROW_ERR_NOT_FOUND: return "not found";
    case MORROW_ERR_REENTRANT: return "re-entrant VM call";
    case MORROW_ERR_BAD_BYTECODE: return "bad bytecode";
    case MORROW_ERR_UTF8: return "invalid UTF-8";
    case MORROW_ERR_NON_FINITE: return "non-finite float";
    case MORROW_ERR_BAD_STATE: return "bad state";
    case MORROW_ERR_CHECKPOINT: return "invalid checkpoint";
    case MORROW_ERR_CONFIG: return "configuration rejected";
    case MORROW_ERR_INTERNAL: return "internal error";
    }
    return "unknown status";
}

inline Error make_error(morrow_status status, std::string_view context) {
    std::string message(context);
    message += ": ";
    message += status_name(status);
    return Error{status, std::move(message), std::nullopt};
}

// The error a host function returns to fail its call with a HostError trap
// carrying `message`.
inline Error host_error(std::string message) {
    return Error{MORROW_ERR_TRAP, std::move(message), std::nullopt};
}

template <class T>
class [[nodiscard]] Result {
public:
    Result(T value) : inner_(std::in_place_index<0>, std::move(value)) {}
    Result(Error error) : inner_(std::in_place_index<1>, std::move(error)) {}

    bool ok() const noexcept { return inner_.index() == 0; }
    explicit operator bool() const noexcept { return ok(); }

    // Precondition: ok().
    T &value() & noexcept { return *std::get_if<0>(&inner_); }
    const T &value() const & noexcept { return *std::get_if<0>(&inner_); }
    T &&value() && noexcept { return std::move(*std::get_if<0>(&inner_)); }
    T *operator->() noexcept { return std::get_if<0>(&inner_); }
    const T *operator->() const noexcept { return std::get_if<0>(&inner_); }
    T &operator*() & noexcept { return value(); }
    const T &operator*() const & noexcept { return value(); }

    // Precondition: !ok().
    const Error &error() const & noexcept { return *std::get_if<1>(&inner_); }
    Error &&error() && noexcept { return std::move(*std::get_if<1>(&inner_)); }

private:
    std::variant<T, Error> inner_;
};

template <>
class [[nodiscard]] Result<void> {
public:
    Result() = default;
    Result(Error error) : error_(std::move(error)) {}

    bool ok() const noexcept { return !error_.has_value(); }
    explicit operator bool() const noexcept { return ok(); }
    const Error &error() const & noexcept { return *error_; }
    Error &&error() && noexcept { return std::move(*error_); }

private:
    std::optional<Error> error_;
};

namespace detail {

template <class T, void (*Free)(T *)>
struct Deleter {
    void operator()(T *p) const noexcept { Free(p); }
};

template <class T, void (*Free)(T *)>
using Handle = std::unique_ptr<T, Deleter<T, Free>>;

inline morrow_str to_c(std::string_view s) noexcept {
    morrow_str out;
    out.ptr = s.data();
    out.len = s.size();
    return out;
}

inline std::string_view from_c(morrow_str s) noexcept {
    if (s.ptr == nullptr || s.len == 0) {
        return {};
    }
    return std::string_view(s.ptr, s.len);
}

inline Result<void> check(morrow_status status, std::string_view context) {
    if (status == MORROW_OK) {
        return {};
    }
    return make_error(status, context);
}

inline Stats stats_of(morrow_stats s) noexcept { return Stats{s.fuel_used, s.mem_peak}; }

inline morrow_limits to_c(const Limits &l) noexcept {
    morrow_limits out;
    out.fuel = l.fuel;
    out.memory_bytes = l.memory_bytes;
    out.call_depth = l.call_depth;
    return out;
}

// Copies a trap into C++ and frees the C handle.
inline TrapInfo take_trap(morrow_trap *trap) {
    TrapInfo info;
    info.kind = morrow_trap_kind_get(trap);
    info.message = std::string(from_c(morrow_trap_message(trap)));
    info.json = std::string(from_c(morrow_trap_json(trap)));
    info.stats = stats_of(morrow_trap_stats(trap));
    morrow_trap_free(trap);
    return info;
}

inline Error trap_error(morrow_trap *trap) {
    TrapInfo info = take_trap(trap);
    std::string message = info.message;
    return Error{MORROW_ERR_TRAP, std::move(message), std::move(info)};
}

inline std::vector<std::uint8_t> take_buffer(morrow_buffer *buf) {
    morrow_bytes bytes = morrow_buffer_bytes(buf);
    std::vector<std::uint8_t> out;
    if (bytes.ptr != nullptr && bytes.len > 0) {
        out.assign(bytes.ptr, bytes.ptr + bytes.len);
    }
    morrow_buffer_free(buf);
    return out;
}

inline std::string take_buffer_string(morrow_buffer *buf) {
    morrow_bytes bytes = morrow_buffer_bytes(buf);
    std::string out;
    if (bytes.ptr != nullptr && bytes.len > 0) {
        out.assign(reinterpret_cast<const char *>(bytes.ptr), bytes.len);
    }
    morrow_buffer_free(buf);
    return out;
}

} // namespace detail

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

class Value;

// An Int or String map key.
using MapKey = std::variant<std::int64_t, std::string>;

struct MapEntry;

// A borrowed, read-only view of a value. It stays valid until the owning
// Value (or VM-owned argument) is freed or mutated. Never free it.
class ValueRef {
public:
    ValueRef() = default;
    explicit ValueRef(const morrow_value *p) noexcept : p_(p) {}

    const morrow_value *get() const noexcept { return p_; }
    bool valid() const noexcept { return p_ != nullptr; }

    morrow_value_kind kind() const noexcept { return morrow_value_kind_get(p_); }

    Result<bool> as_bool() const {
        bool out = false;
        if (auto r = detail::check(morrow_value_as_bool(p_, &out), "as_bool"); !r) {
            return std::move(r).error();
        }
        return out;
    }

    Result<std::int64_t> as_int() const {
        std::int64_t out = 0;
        if (auto r = detail::check(morrow_value_as_int(p_, &out), "as_int"); !r) {
            return std::move(r).error();
        }
        return out;
    }

    Result<double> as_float() const {
        double out = 0.0;
        if (auto r = detail::check(morrow_value_as_float(p_, &out), "as_float"); !r) {
            return std::move(r).error();
        }
        return out;
    }

    // Borrowed UTF-8 text of a String value.
    Result<std::string_view> as_str() const {
        morrow_str out{};
        if (auto r = detail::check(morrow_value_as_str(p_, &out), "as_str"); !r) {
            return std::move(r).error();
        }
        return detail::from_c(out);
    }

    // Number of list elements, map entries, fields, or string bytes.
    std::size_t len() const noexcept { return morrow_value_len(p_); }

    // List element `index`, or nullopt when out of range or not a list.
    std::optional<ValueRef> at(std::size_t index) const noexcept {
        const morrow_value *p = morrow_value_list_get(p_, index);
        if (p == nullptr) {
            return std::nullopt;
        }
        return ValueRef(p);
    }

    // Record or variant field `index`, or nullopt.
    std::optional<ValueRef> field(std::size_t index) const noexcept {
        const morrow_value *p = morrow_value_field_get(p_, index);
        if (p == nullptr) {
            return std::nullopt;
        }
        return ValueRef(p);
    }

    // Map entry `index`; entries are sorted by key.
    Result<MapEntry> map_entry(std::size_t index) const;

    Result<std::string_view> type_name() const {
        morrow_str out{};
        if (auto r = detail::check(morrow_value_type_name(p_, &out), "type_name"); !r) {
            return std::move(r).error();
        }
        return detail::from_c(out);
    }

    Result<std::string_view> variant_name() const {
        morrow_str out{};
        if (auto r = detail::check(morrow_value_variant_name(p_, &out), "variant_name"); !r) {
            return std::move(r).error();
        }
        return detail::from_c(out);
    }

    // Morrow's canonical printable form, for example `Point(1, 0.5)`.
    Result<std::string> canonical() const {
        morrow_buffer *buf = nullptr;
        if (auto r = detail::check(morrow_value_format_canonical(p_, &buf), "format_canonical"); !r) {
            return std::move(r).error();
        }
        return detail::take_buffer_string(buf);
    }

    // A deep, owned copy of this value.
    Result<Value> clone() const;

private:
    const morrow_value *p_ = nullptr;
};

struct MapEntry {
    MapKey key;
    ValueRef value;
};

// An owned value tree. Container operations (push, insert, record, variant)
// consume the values passed to them, also on failure.
class Value {
public:
    Value() = default;
    explicit Value(morrow_value *p) noexcept : p_(p) {}

    static Value unit() noexcept { return Value(morrow_value_unit()); }
    static Value boolean(bool b) noexcept { return Value(morrow_value_bool(b)); }
    static Value integer(std::int64_t n) noexcept { return Value(morrow_value_int(n)); }
    static Value list() noexcept { return Value(morrow_value_list_new()); }
    static Value map() noexcept { return Value(morrow_value_map_new()); }

    // NaN and infinities fail with MORROW_ERR_NON_FINITE.
    static Result<Value> floating(double f) {
        morrow_value *out = nullptr;
        if (auto r = detail::check(morrow_value_float(f, &out), "float"); !r) {
            return std::move(r).error();
        }
        return Value(out);
    }

    // Invalid UTF-8 fails with MORROW_ERR_UTF8.
    static Result<Value> string(std::string_view s) {
        morrow_value *out = nullptr;
        if (auto r = detail::check(morrow_value_string(detail::to_c(s), &out), "string"); !r) {
            return std::move(r).error();
        }
        return Value(out);
    }

    // A record of `type_name`, for example "Point" or "zdeck.Context".
    static Result<Value> record(std::string_view type_name, std::vector<Value> fields) {
        std::vector<morrow_value *> ptrs = release_all(fields);
        morrow_value *out = nullptr;
        morrow_status status = morrow_value_record_new(
            detail::to_c(type_name), ptrs.empty() ? nullptr : ptrs.data(), ptrs.size(), &out);
        if (auto r = detail::check(status, "record"); !r) {
            return std::move(r).error();
        }
        return Value(out);
    }

    // An enum variant, for example variant("Option", "Some", {Value::integer(1)}).
    static Result<Value> variant(std::string_view type_name, std::string_view variant_name,
                                 std::vector<Value> fields = {}) {
        std::vector<morrow_value *> ptrs = release_all(fields);
        morrow_value *out = nullptr;
        morrow_status status = morrow_value_variant_new(
            detail::to_c(type_name), detail::to_c(variant_name),
            ptrs.empty() ? nullptr : ptrs.data(), ptrs.size(), &out);
        if (auto r = detail::check(status, "variant"); !r) {
            return std::move(r).error();
        }
        return Value(out);
    }

    static Result<Value> some(Value inner) {
        std::vector<Value> fields;
        fields.push_back(std::move(inner));
        return variant("Option", "Some", std::move(fields));
    }
    static Result<Value> none() { return variant("Option", "None"); }

    Result<void> push(Value elem) {
        return detail::check(morrow_value_list_push(get(), elem.release()), "list_push");
    }
    Result<void> insert(std::int64_t key, Value val) {
        return detail::check(morrow_value_map_insert_int(get(), key, val.release()), "map_insert");
    }
    Result<void> insert(std::string_view key, Value val) {
        return detail::check(morrow_value_map_insert_str(get(), detail::to_c(key), val.release()),
                             "map_insert");
    }

    ValueRef ref() const noexcept { return ValueRef(p_.get()); }
    morrow_value *get() const noexcept { return p_.get(); }
    bool valid() const noexcept { return p_ != nullptr; }
    morrow_value *release() noexcept { return p_.release(); }

private:
    static std::vector<morrow_value *> release_all(std::vector<Value> &values) {
        std::vector<morrow_value *> ptrs;
        ptrs.reserve(values.size());
        for (Value &v : values) {
            ptrs.push_back(v.release());
        }
        return ptrs;
    }

    detail::Handle<morrow_value, morrow_value_free> p_;
};

inline Result<MapEntry> ValueRef::map_entry(std::size_t index) const {
    morrow_value_kind key_kind = MORROW_VAL_UNIT;
    std::int64_t int_key = 0;
    morrow_str str_key{};
    const morrow_value *val = nullptr;
    morrow_status status = morrow_value_map_entry(p_, index, &key_kind, &int_key, &str_key, &val);
    if (auto r = detail::check(status, "map_entry"); !r) {
        return std::move(r).error();
    }
    if (key_kind == MORROW_VAL_STRING) {
        return MapEntry{MapKey(std::string(detail::from_c(str_key))), ValueRef(val)};
    }
    return MapEntry{MapKey(int_key), ValueRef(val)};
}

inline Result<Value> ValueRef::clone() const {
    switch (kind()) {
    case MORROW_VAL_UNIT:
        return Value::unit();
    case MORROW_VAL_BOOL: {
        auto b = as_bool();
        if (!b) {
            return std::move(b).error();
        }
        return Value::boolean(*b);
    }
    case MORROW_VAL_INT: {
        auto n = as_int();
        if (!n) {
            return std::move(n).error();
        }
        return Value::integer(*n);
    }
    case MORROW_VAL_FLOAT: {
        auto f = as_float();
        if (!f) {
            return std::move(f).error();
        }
        return Value::floating(*f);
    }
    case MORROW_VAL_STRING: {
        auto s = as_str();
        if (!s) {
            return std::move(s).error();
        }
        return Value::string(*s);
    }
    case MORROW_VAL_LIST: {
        Value out = Value::list();
        for (std::size_t i = 0; i < len(); ++i) {
            auto elem = at(i);
            if (!elem) {
                return make_error(MORROW_ERR_INTERNAL, "clone list");
            }
            auto copy = elem->clone();
            if (!copy) {
                return std::move(copy).error();
            }
            if (auto r = out.push(std::move(copy).value()); !r) {
                return std::move(r).error();
            }
        }
        return out;
    }
    case MORROW_VAL_MAP: {
        Value out = Value::map();
        for (std::size_t i = 0; i < len(); ++i) {
            auto entry = map_entry(i);
            if (!entry) {
                return std::move(entry).error();
            }
            auto copy = entry->value.clone();
            if (!copy) {
                return std::move(copy).error();
            }
            Result<void> r = std::holds_alternative<std::string>(entry->key)
                                 ? out.insert(std::string_view(*std::get_if<std::string>(&entry->key)),
                                              std::move(copy).value())
                                 : out.insert(*std::get_if<std::int64_t>(&entry->key),
                                              std::move(copy).value());
            if (!r) {
                return std::move(r).error();
            }
        }
        return out;
    }
    case MORROW_VAL_RECORD:
    case MORROW_VAL_VARIANT: {
        std::vector<Value> fields;
        fields.reserve(len());
        for (std::size_t i = 0; i < len(); ++i) {
            auto f = field(i);
            if (!f) {
                return make_error(MORROW_ERR_INTERNAL, "clone field");
            }
            auto copy = f->clone();
            if (!copy) {
                return std::move(copy).error();
            }
            fields.push_back(std::move(copy).value());
        }
        auto type = type_name();
        if (!type) {
            return std::move(type).error();
        }
        if (kind() == MORROW_VAL_RECORD) {
            return Value::record(*type, std::move(fields));
        }
        auto var = variant_name();
        if (!var) {
            return std::move(var).error();
        }
        return Value::variant(*type, *var, std::move(fields));
    }
    }
    return make_error(MORROW_ERR_INTERNAL, "clone: unknown value kind");
}

// ---------------------------------------------------------------------------
// Compilation
// ---------------------------------------------------------------------------

class Program {
public:
    explicit Program(morrow_program *p) noexcept : p_(p) {}

    // Decodes and validates an MRBC bytecode image.
    static Result<Program> load(std::span<const std::uint8_t> image) {
        morrow_program *out = nullptr;
        morrow_status status = morrow_program_load(image.empty() ? nullptr : image.data(), image.size(), &out);
        if (auto r = detail::check(status, "program_load"); !r) {
            return std::move(r).error();
        }
        return Program(out);
    }

    // Serializes the program as an MRBC bytecode image.
    Result<std::vector<std::uint8_t>> encode() const {
        morrow_buffer *buf = nullptr;
        if (auto r = detail::check(morrow_program_encode(get(), &buf), "program_encode"); !r) {
            return std::move(r).error();
        }
        return detail::take_buffer(buf);
    }

    std::uint64_t logical_size() const noexcept { return morrow_program_logical_size(get()); }

    // The canonical capability manifest: exports with the externs each may
    // call, all externs, all user types, and the bytecode image's SHA-256.
    Result<std::string> schema_json() const {
        morrow_buffer *buf = nullptr;
        if (auto r = detail::check(morrow_program_schema_json(get(), &buf), "schema_json"); !r) {
            return std::move(r).error();
        }
        return detail::take_buffer_string(buf);
    }

    // The sorted qualified names of the externs `export_name` can reach, as a
    // JSON array. An unknown export fails with MORROW_ERR_NOT_FOUND.
    Result<std::string> export_reaches_json(std::string_view export_name) const {
        morrow_buffer *buf = nullptr;
        morrow_status status = morrow_program_reaches_json(get(), detail::to_c(export_name), &buf);
        if (auto r = detail::check(status, "reaches_json"); !r) {
            return std::move(r).error();
        }
        return detail::take_buffer_string(buf);
    }

    // Replays a recorded JSON transcript offline against this program and
    // returns the JSON replay report. Divergence fails with MORROW_ERR_BAD_STATE.
    Result<std::string> replay_json(std::string_view transcript_json) const {
        morrow_buffer *buf = nullptr;
        morrow_status status = morrow_replay_json(get(), detail::to_c(transcript_json), &buf);
        if (status != MORROW_OK) {
            std::string_view msg = detail::from_c(morrow_last_error());
            if (!msg.empty()) {
                return Error{status, std::string(msg), std::nullopt};
            }
            return make_error(status, "replay_json");
        }
        return detail::take_buffer_string(buf);
    }

    morrow_program *get() const noexcept { return p_.get(); }

private:
    detail::Handle<morrow_program, morrow_program_free> p_;
};

// A set of named in-memory modules.
class SourceSet {
public:
    SourceSet() noexcept : p_(morrow_sources_new()) {}

    Result<void> add(std::string_view name, std::string_view text) {
        return detail::check(morrow_sources_add(get(), detail::to_c(name), detail::to_c(text)),
                             "sources_add");
    }

    // Compiles the set starting at `root`. A compile error returns
    // MORROW_ERR_COMPILE with the diagnostics JSON as the error message.
    Result<Program> compile(std::string_view root) const {
        morrow_program *program = nullptr;
        morrow_diagnostics *diags = nullptr;
        morrow_status status = morrow_compile(get(), detail::to_c(root), &program, &diags);
        if (status == MORROW_OK) {
            morrow_diagnostics_free(diags);
            return Program(program);
        }
        if (diags != nullptr) {
            std::string json(detail::from_c(morrow_diagnostics_json(diags)));
            morrow_diagnostics_free(diags);
            return Error{status, std::move(json), std::nullopt};
        }
        return make_error(status, "compile");
    }

    morrow_sources *get() const noexcept { return p_.get(); }

private:
    detail::Handle<morrow_sources, morrow_sources_free> p_;
};

// ---------------------------------------------------------------------------
// Linking
// ---------------------------------------------------------------------------

// A host function. The arguments are owned copies that stay valid for the
// whole call. Return an owned Value, or host_error(message) to fail the call
// with a HostError trap.
using HostFn = std::function<Result<Value>(std::span<const ValueRef>)>;
using HostMap = std::unordered_map<std::string, HostFn>;

class Instance {
public:
    Instance(morrow_instance *p, std::shared_ptr<const HostMap> hosts) noexcept
        : p_(p), hosts_(std::move(hosts)) {}

    morrow_instance *get() const noexcept { return p_.get(); }

    // The host function bound to `name`, or nullptr.
    const HostFn *host(std::string_view name) const {
        if (!hosts_) {
            return nullptr;
        }
        auto it = hosts_->find(std::string(name));
        return it == hosts_->end() ? nullptr : &it->second;
    }

private:
    detail::Handle<morrow_instance, morrow_instance_free> p_;
    std::shared_ptr<const HostMap> hosts_;
};

class Linker {
public:
    Linker() noexcept : p_(morrow_linker_new()) {}

    // Binds `fn` to `qualified_name` (for example "host.lookup"). The callable
    // stays on the C++ side; the extern is declared deferred.
    Result<void> bind(std::string_view qualified_name, HostFn fn) {
        if (!fn) {
            return make_error(MORROW_ERR_INVALID_ARG, "bind");
        }
        if (auto r = defer(qualified_name); !r) {
            return r;
        }
        hosts_[std::string(qualified_name)] = std::move(fn);
        return {};
    }

    // Declares `qualified_name` deferred without a callable. A run reaching it
    // stops with StepHostCall; answer it with Vm::provide or provide_error.
    Result<void> defer(std::string_view qualified_name) {
        return detail::check(morrow_linker_defer(get(), detail::to_c(qualified_name)), "linker_defer");
    }

    // Links `program`. The instance keeps a snapshot of the bound callables.
    Result<Instance> instantiate(const Program &program) const {
        morrow_instance *out = nullptr;
        if (auto r = detail::check(morrow_linker_instantiate(get(), program.get(), &out), "instantiate"); !r) {
            return std::move(r).error();
        }
        return Instance(out, std::make_shared<const HostMap>(hosts_));
    }

    morrow_linker *get() const noexcept { return p_.get(); }

private:
    detail::Handle<morrow_linker, morrow_linker_free> p_;
    HostMap hosts_;
};

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

struct StepDone {
    Value value;
    Stats stats;
};

struct StepYielded {};

// A deferred host call. Name and arguments are owned copies.
struct StepHostCall {
    std::string name;
    std::vector<Value> args;

    std::vector<ValueRef> arg_refs() const {
        std::vector<ValueRef> refs;
        refs.reserve(args.size());
        for (const Value &v : args) {
            refs.push_back(v.ref());
        }
        return refs;
    }
};

using Step = std::variant<StepDone, StepYielded, StepHostCall>;

struct CallOutcome {
    Value value;
    Stats stats;
};

// Use the whole remaining budget in one slice.
inline constexpr std::uint64_t kUnlimitedSlice = std::numeric_limits<std::uint64_t>::max();

class Vm {
public:
    Vm() noexcept : p_(morrow_vm_new()) {}

    // Begins a stepped run of `export_name` without executing any instruction.
    // The fuel limit covers the whole run. The VM keeps its own reference to
    // the instance's C handle.
    Result<void> start(const Instance &instance, std::string_view export_name,
                       std::span<const ValueRef> args = {},
                       const std::optional<Limits> &limits = std::nullopt) {
        std::vector<const morrow_value *> ptrs = pointers(args);
        morrow_limits c_limits{};
        const morrow_limits *lp = nullptr;
        if (limits) {
            c_limits = detail::to_c(*limits);
            lp = &c_limits;
        }
        morrow_trap *trap = nullptr;
        morrow_status status = morrow_vm_start(get(), instance.get(), detail::to_c(export_name),
                                               ptrs.empty() ? nullptr : ptrs.data(), ptrs.size(), lp, &trap);
        if (status == MORROW_ERR_TRAP && trap != nullptr) {
            return detail::trap_error(trap);
        }
        return detail::check(status, "start");
    }

    // Runs until the run finishes, traps, calls a deferred extern, or has used
    // at least `slice_fuel` fuel in this slice. A trap ends the run and is
    // returned as an Error with `trap` set.
    Result<Step> resume(std::uint64_t slice_fuel) {
        morrow_step_kind kind = MORROW_STEP_DONE;
        morrow_value *result = nullptr;
        morrow_trap *trap = nullptr;
        morrow_stats stats{};
        morrow_status status = morrow_vm_resume(get(), slice_fuel, &kind, &result, &trap, &stats);
        if (status == MORROW_ERR_TRAP && trap != nullptr) {
            return detail::trap_error(trap);
        }
        if (auto r = detail::check(status, "resume"); !r) {
            return std::move(r).error();
        }
        switch (kind) {
        case MORROW_STEP_DONE:
            return Step(StepDone{Value(result), detail::stats_of(stats)});
        case MORROW_STEP_YIELDED:
            return Step(StepYielded{});
        case MORROW_STEP_HOST_CALL: {
            auto pending = pending_call();
            if (!pending) {
                return std::move(pending).error();
            }
            return Step(std::move(pending).value());
        }
        }
        return make_error(MORROW_ERR_INTERNAL, "resume: unknown step kind");
    }

    // Copies the pending deferred call out of the VM.
    Result<StepHostCall> pending_call() const {
        morrow_str name{};
        const morrow_value *const *args = nullptr;
        std::size_t argc = 0;
        if (auto r = detail::check(morrow_vm_pending_call(get(), &name, &args, &argc), "pending_call"); !r) {
            return std::move(r).error();
        }
        StepHostCall call{std::string(detail::from_c(name)), {}};
        call.args.reserve(argc);
        std::span<const morrow_value *const> borrowed(args, argc);
        for (const morrow_value *arg : borrowed) {
            auto copy = ValueRef(arg).clone();
            if (!copy) {
                return std::move(copy).error();
            }
            call.args.push_back(std::move(copy).value());
        }
        return call;
    }

    // Answers the pending call. `reply` is consumed even on failure. A
    // MORROW_ERR_TRAP status means the run trapped; the next resume reports it.
    Result<void> provide(Value reply, std::uint64_t host_fuel = 0) {
        return detail::check(morrow_vm_provide(get(), reply.release(), host_fuel), "provide");
    }

    // Fails the pending call with a HostError trap. It returns
    // MORROW_ERR_TRAP; the next resume reports the trap.
    Result<void> provide_error(std::string_view message) {
        return detail::check(morrow_vm_provide_error(get(), detail::to_c(message)), "provide_error");
    }

    // Abandons the active run, if any.
    void cancel() noexcept { morrow_vm_cancel(get()); }

    // Enables or disables flight recording for subsequent runs on this VM.
    Result<void> set_recording(bool enabled) {
        return detail::check(morrow_vm_set_recording(get(), enabled), "set_recording");
    }

    // Takes the most recent completed transcript JSON from this VM.
    Result<std::string> take_transcript_json() {
        morrow_buffer *buf = nullptr;
        morrow_status status = morrow_vm_take_transcript_json(get(), &buf);
        if (auto r = detail::check(status, "take_transcript_json"); !r) {
            return std::move(r).error();
        }
        return detail::take_buffer_string(buf);
    }

    // Runs `export_name` to completion, dispatching every deferred host call
    // to the callable the instance has bound for it. `slice_fuel` only bounds
    // each internal resume; the result is identical for any slice size.
    Result<CallOutcome> call(const Instance &instance, std::string_view export_name,
                             std::span<const ValueRef> args = {},
                             const std::optional<Limits> &limits = std::nullopt,
                             std::uint64_t slice_fuel = kUnlimitedSlice) {
        if (auto r = start(instance, export_name, args, limits); !r) {
            return std::move(r).error();
        }
        for (;;) {
            auto step = resume(slice_fuel);
            if (!step) {
                cancel();
                return std::move(step).error();
            }
            if (auto *done = std::get_if<StepDone>(&step.value())) {
                return CallOutcome{std::move(done->value), done->stats};
            }
            auto *call = std::get_if<StepHostCall>(&step.value());
            if (call == nullptr) {
                continue;
            }
            if (auto r = dispatch(instance, *call); !r) {
                cancel();
                return std::move(r).error();
            }
        }
    }

    morrow_vm *get() const noexcept { return p_.get(); }

private:
    static std::vector<const morrow_value *> pointers(std::span<const ValueRef> args) {
        std::vector<const morrow_value *> ptrs;
        ptrs.reserve(args.size());
        for (const ValueRef &a : args) {
            ptrs.push_back(a.get());
        }
        return ptrs;
    }

    // Answers one host call. Only an unexpected failure is returned; a host
    // error or a rejected reply becomes a trap the next resume reports.
    Result<void> dispatch(const Instance &instance, const StepHostCall &call) {
        const HostFn *fn = instance.host(call.name);
        morrow_status status;
        if (fn == nullptr) {
            std::string message = "no host function bound for " + call.name;
            status = morrow_vm_provide_error(get(), detail::to_c(message));
        } else {
            std::vector<ValueRef> refs = call.arg_refs();
            Result<Value> reply = (*fn)(std::span<const ValueRef>(refs));
            if (reply) {
                status = morrow_vm_provide(get(), std::move(reply).value().release(), 0);
            } else {
                status = morrow_vm_provide_error(get(), detail::to_c(reply.error().message));
            }
        }
        if (status == MORROW_OK || status == MORROW_ERR_TRAP) {
            return {};
        }
        return make_error(status, "provide " + call.name);
    }

    detail::Handle<morrow_vm, morrow_vm_free> p_;
};

} // namespace morrow

#endif // MORROW_HPP
