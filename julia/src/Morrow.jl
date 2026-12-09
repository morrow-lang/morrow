module Morrow

using Libdl

export ABI_VERSION,
       UNLIMITED_SLICE,
       I64_MIN,
       I64_MAX,
       Status,
       TrapKind,
       ValueKind,
       Stats,
       Limits,
       MorrowError,
       CompileError,
       TrapError,
       HostCallError,
       Record,
       Variant,
       option_some,
       option_none,
       result_ok,
       result_err,
       canonical,
       CallResult,
       StepDone,
       StepYielded,
       StepHostCall,
       SourceSet,
       Program,
       Linker,
       Instance,
       Vm,
       abi_version,
       add!,
       compile,
       load_program,
       encode,
       logical_size,
       schema_json,
       export_reaches_json,
       replay_json,
       bind!,
       defer!,
       instantiate,
       start!,
       resume!,
       pending_call,
       provide!,
       provide_error!,
       cancel!,
       set_recording!,
       take_transcript_json!,
       call_export

const ABI_VERSION = UInt32(1)
const UNLIMITED_SLICE = typemax(UInt64)
const I64_MIN = typemin(Int64)
const I64_MAX = typemax(Int64)

# ---------------------------------------------------------------------------
# C99 ABI types (c/include/morrow.h)
# ---------------------------------------------------------------------------

module Status
    const OK           = Int32(0)
    const INVALID_ARG  = Int32(1)
    const COMPILE      = Int32(2)
    const LINK         = Int32(3)
    const TRAP         = Int32(4)
    const TYPE         = Int32(5)
    const NOT_FOUND    = Int32(6)
    const REENTRANT    = Int32(7)
    const BAD_BYTECODE = Int32(8)
    const UTF8         = Int32(9)
    const NON_FINITE   = Int32(10)
    const BAD_STATE    = Int32(11)
    const CHECKPOINT   = Int32(12)
    const INTERNAL     = Int32(255)

    function name_for(code::Integer)::String
        c = Int32(code)
        c == OK           && return "ok"
        c == INVALID_ARG  && return "invalid_arg"
        c == COMPILE      && return "compile"
        c == LINK         && return "link"
        c == TRAP         && return "trap"
        c == TYPE         && return "type"
        c == NOT_FOUND    && return "not_found"
        c == REENTRANT    && return "reentrant"
        c == BAD_BYTECODE && return "bad_bytecode"
        c == UTF8         && return "utf8"
        c == NON_FINITE   && return "non_finite"
        c == BAD_STATE    && return "bad_state"
        c == CHECKPOINT   && return "checkpoint"
        return "internal"
    end
end

module TrapKind
    const NONE                = Int32(0)
    const OUT_OF_FUEL         = Int32(1)
    const OUT_OF_MEMORY       = Int32(2)
    const CALL_DEPTH_EXCEEDED = Int32(3)
    const INTEGER_OVERFLOW    = Int32(4)
    const DIVISION_BY_ZERO    = Int32(5)
    const FLOAT_NOT_FINITE    = Int32(6)
    const INDEX_OUT_OF_BOUNDS = Int32(7)
    const KEY_NOT_FOUND       = Int32(8)
    const HOST_ERROR          = Int32(9)
    const HOST_TYPE_MISMATCH  = Int32(10)
    const BAD_BYTECODE        = Int32(11)
    const ASSERTION_FAILED    = Int32(12)
end

module ValueKind
    const UNIT    = Int32(0)
    const BOOL    = Int32(1)
    const INT     = Int32(2)
    const FLOAT   = Int32(3)
    const STRING  = Int32(4)
    const LIST    = Int32(5)
    const MAP     = Int32(6)
    const RECORD  = Int32(7)
    const VARIANT = Int32(8)
end

struct MorrowStr
    ptr::Ptr{UInt8}
    len::Csize_t
end

struct MorrowBytes
    ptr::Ptr{UInt8}
    len::Csize_t
end

struct MorrowLimits
    fuel::UInt64
    memory_bytes::UInt64
    call_depth::UInt32
end

struct MorrowStats
    fuel_used::UInt64
    mem_peak::UInt64
end

# ---------------------------------------------------------------------------
# Library loader
# ---------------------------------------------------------------------------

const _LIB = Ref{Ptr{Cvoid}}(C_NULL)
const _SYMS = Dict{Symbol, Ptr{Cvoid}}()

function _default_library_names()::Vector{String}
    if Sys.isapple()
        return ["libmorrow_ffi.dylib"]
    elseif Sys.iswindows()
        return ["morrow_ffi.dll"]
    else
        return ["libmorrow_ffi.so"]
    end
end

function _load_library()::Ptr{Cvoid}
    env = get(ENV, "MORROW_LIB", "")
    if !isempty(env)
        return Libdl.dlopen(env)
    end

    names = _default_library_names()
    repo_root = normpath(joinpath(@__DIR__, "..", ".."))
    candidates = String[]
    for name in names
        push!(candidates, joinpath(repo_root, "target", "debug", name))
        push!(candidates, joinpath(pwd(), "target", "debug", name))
        push!(candidates, joinpath(@__DIR__, name))
    end
    append!(candidates, names)

    errors = String[]
    seen = Set{String}()
    for path in candidates
        path in seen && continue
        push!(seen, path)
        if (occursin('/', path) || occursin('\\', path)) && !isfile(path)
            continue
        end
        try
            return Libdl.dlopen(path)
        catch e
            push!(errors, "$(path): $(e)")
        end
    end

    detail = isempty(errors) ? "" : " ($(join(errors, "; ")))"
    error("could not load the Morrow shared library; build it with `cargo build -p morrow-ffi` and set MORROW_LIB to its path$(detail)")
end

function _ensure_loaded()::Ptr{Cvoid}
    if _LIB[] == C_NULL
        h = _load_library()
        _LIB[] = h
        ver = ccall(Libdl.dlsym(h, :morrow_abi_version), UInt32, ())
        if ver != ABI_VERSION
            _LIB[] = C_NULL
            error("Morrow ABI version mismatch: this binding needs $(ABI_VERSION), the loaded library reports $(ver)")
        end
    end
    return _LIB[]
end

@inline function _sym(name::Symbol)::Ptr{Cvoid}
    ptr = get(_SYMS, name, C_NULL)
    if ptr == C_NULL
        ptr = Libdl.dlsym(_ensure_loaded(), name)
        _SYMS[name] = ptr
    end
    return ptr
end

function __init__()
    _ensure_loaded()
    return nothing
end

# ---------------------------------------------------------------------------
# Errors & data structs
# ---------------------------------------------------------------------------

struct Stats
    fuel_used::UInt64
    mem_peak::UInt64
end

struct Limits
    fuel::UInt64
    memory_bytes::UInt64
    call_depth::UInt32
end

Limits(; fuel::Integer = 100_000, memory_bytes::Integer = 1024 * 1024, call_depth::Integer = 64) =
    Limits(UInt64(fuel), UInt64(memory_bytes), UInt32(call_depth))

_c_limits(l::Limits) = MorrowLimits(l.fuel, l.memory_bytes, l.call_depth)

struct MorrowError <: Exception
    status::Int32
    message::String
end

Base.showerror(io::IO, e::MorrowError) = print(io, "MorrowError($(Status.name_for(e.status))): $(e.message)")

struct CompileError <: Exception
    status::Int32
    diagnostics_json::String
end

CompileError(json::String) = CompileError(Status.COMPILE, json)
Base.showerror(io::IO, e::CompileError) = print(io, "CompileError: $(e.diagnostics_json)")

struct TrapError <: Exception
    kind::Int32
    message::String
    json::String
    stats::Stats
end

Base.showerror(io::IO, e::TrapError) = print(io, "TrapError(kind=$(e.kind)): $(e.message)")

struct HostCallError <: Exception
    message::String
end

Base.showerror(io::IO, e::HostCallError) = print(io, "HostCallError: $(e.message)")

function _check(status::Int32, context::AbstractString)
    if status != Status.OK
        throw(MorrowError(status, "$(context): $(Status.name_for(status))"))
    end
    return nothing
end

# ---------------------------------------------------------------------------
# String and buffer helpers
# ---------------------------------------------------------------------------

function _from_morrow_str(s::MorrowStr)::String
    if s.ptr == C_NULL || s.len == 0
        return ""
    end
    return unsafe_string(s.ptr, s.len)
end

function _take_buffer_bytes(buf::Ptr{Cvoid})::Vector{UInt8}
    buf == C_NULL && return UInt8[]
    try
        view = ccall(_sym(:morrow_buffer_bytes), MorrowBytes, (Ptr{Cvoid},), buf)
        if view.ptr == C_NULL || view.len == 0
            return UInt8[]
        end
        out = Vector{UInt8}(undef, Int(view.len))
        unsafe_copyto!(pointer(out), view.ptr, Int(view.len))
        return out
    finally
        ccall(_sym(:morrow_buffer_free), Cvoid, (Ptr{Cvoid},), buf)
    end
end

_take_buffer_string(buf::Ptr{Cvoid})::String = String(_take_buffer_bytes(buf))

function _with_str(f::Function, s::AbstractString)
    bytes = codeunits(String(s))
    GC.@preserve bytes begin
        ptr = isempty(bytes) ? Ptr{UInt8}(C_NULL) : pointer(bytes)
        return f(MorrowStr(ptr, Csize_t(length(bytes))))
    end
end

function _with_bytes(f::Function, bytes::Vector{UInt8})
    GC.@preserve bytes begin
        ptr = isempty(bytes) ? Ptr{UInt8}(C_NULL) : pointer(bytes)
        return f(MorrowStr(ptr, Csize_t(length(bytes))))
    end
end

# ---------------------------------------------------------------------------
# Values
# ---------------------------------------------------------------------------

struct Record
    type_name::String
    fields::Vector{Any}
end

Record(type_name::AbstractString, fields = Any[]) = Record(String(type_name), collect(Any, fields))
Base.:(==)(a::Record, b::Record) = a.type_name == b.type_name && a.fields == b.fields

struct Variant
    type_name::String
    variant_name::String
    fields::Vector{Any}
end

Variant(type_name::AbstractString, variant_name::AbstractString, fields = Any[]) =
    Variant(String(type_name), String(variant_name), collect(Any, fields))
Base.:(==)(a::Variant, b::Variant) =
    a.type_name == b.type_name && a.variant_name == b.variant_name && a.fields == b.fields

option_some(value) = Variant("Option", "Some", Any[value])
option_none() = Variant("Option", "None", Any[])
result_ok(value) = Variant("Result", "Ok", Any[value])
result_err(err) = Variant("Result", "Err", Any[err])

function _check_i64(v::Integer)::Int64
    if v isa Bool
        throw(ArgumentError("Bool cannot be used as a Morrow Int"))
    end
    if v < I64_MIN || v > I64_MAX
        throw(OverflowError("$(v) does not fit in a signed 64-bit Morrow Int"))
    end
    return Int64(v)
end

function _convert_all(values)::Vector{Ptr{Cvoid}}
    ptrs = Ptr{Cvoid}[]
    try
        for v in values
            push!(ptrs, _to_c(v))
        end
    catch
        for p in ptrs
            ccall(_sym(:morrow_value_free), Cvoid, (Ptr{Cvoid},), p)
        end
        rethrow()
    end
    return ptrs
end

function _to_c(value)::Ptr{Cvoid}
    if value === nothing
        return ccall(_sym(:morrow_value_unit), Ptr{Cvoid}, ())
    elseif value isa Bool
        return ccall(_sym(:morrow_value_bool), Ptr{Cvoid}, (UInt8,), value ? UInt8(1) : UInt8(0))
    elseif value isa Integer
        return ccall(_sym(:morrow_value_int), Ptr{Cvoid}, (Int64,), _check_i64(value))
    elseif value isa AbstractFloat
        f = Float64(value)
        if !isfinite(f)
            throw(DomainError(f, "Morrow Float must be finite"))
        end
        out = Ref{Ptr{Cvoid}}(C_NULL)
        st = ccall(_sym(:morrow_value_float), Int32, (Float64, Ref{Ptr{Cvoid}}), f, out)
        _check(st, "float")
        return out[]
    elseif value isa AbstractString
        out = Ref{Ptr{Cvoid}}(C_NULL)
        st = _with_str(value) do ms
            ccall(_sym(:morrow_value_string), Int32, (MorrowStr, Ref{Ptr{Cvoid}}), ms, out)
        end
        _check(st, "string")
        return out[]
    elseif value isa AbstractVector || value isa Tuple
        list_ptr = ccall(_sym(:morrow_value_list_new), Ptr{Cvoid}, ())
        try
            for item in value
                elem = _to_c(item)
                # morrow_value_list_push consumes elem even on failure.
                st = ccall(_sym(:morrow_value_list_push), Int32, (Ptr{Cvoid}, Ptr{Cvoid}), list_ptr, elem)
                _check(st, "list push")
            end
        catch
            ccall(_sym(:morrow_value_free), Cvoid, (Ptr{Cvoid},), list_ptr)
            rethrow()
        end
        return list_ptr
    elseif value isa AbstractDict
        return _map_to_c(value)
    elseif value isa Record
        ptrs = _convert_all(value.fields)
        out = Ref{Ptr{Cvoid}}(C_NULL)
        st = _with_str(value.type_name) do tname
            GC.@preserve ptrs begin
                arr = isempty(ptrs) ? Ptr{Ptr{Cvoid}}(C_NULL) : pointer(ptrs)
                # morrow_value_record_new consumes all field handles even on failure.
                ccall(
                    _sym(:morrow_value_record_new),
                    Int32,
                    (MorrowStr, Ptr{Ptr{Cvoid}}, Csize_t, Ref{Ptr{Cvoid}}),
                    tname, arr, Csize_t(length(ptrs)), out
                )
            end
        end
        _check(st, "record $(value.type_name)")
        return out[]
    elseif value isa Variant
        ptrs = _convert_all(value.fields)
        out = Ref{Ptr{Cvoid}}(C_NULL)
        st = _with_str(value.type_name) do tname
            _with_str(value.variant_name) do vname
                GC.@preserve ptrs begin
                    arr = isempty(ptrs) ? Ptr{Ptr{Cvoid}}(C_NULL) : pointer(ptrs)
                    # morrow_value_variant_new consumes all field handles even on failure.
                    ccall(
                        _sym(:morrow_value_variant_new),
                        Int32,
                        (MorrowStr, MorrowStr, Ptr{Ptr{Cvoid}}, Csize_t, Ref{Ptr{Cvoid}}),
                        tname, vname, arr, Csize_t(length(ptrs)), out
                    )
                end
            end
        end
        _check(st, "variant $(value.type_name)::$(value.variant_name)")
        return out[]
    else
        throw(ArgumentError("cannot convert $(typeof(value)) to a Morrow value"))
    end
end

function _map_to_c(dict::AbstractDict)::Ptr{Cvoid}
    has_int = false
    has_str = false
    for k in keys(dict)
        if k isa Bool
            throw(ArgumentError("Morrow map keys must be Int or String, not Bool"))
        elseif k isa Integer
            has_int = true
        elseif k isa AbstractString
            has_str = true
        else
            throw(ArgumentError("Morrow map keys must be Int or String, got $(typeof(k))"))
        end
    end
    if has_int && has_str
        throw(ArgumentError("Morrow map keys must all be Int or all be String"))
    end

    map_ptr = ccall(_sym(:morrow_value_map_new), Ptr{Cvoid}, ())
    try
        for (k, v) in dict
            val_ptr = _to_c(v)
            if k isa AbstractString
                st = _with_str(k) do ks
                    ccall(_sym(:morrow_value_map_insert_str), Int32, (Ptr{Cvoid}, MorrowStr, Ptr{Cvoid}), map_ptr, ks, val_ptr)
                end
            else
                st = ccall(_sym(:morrow_value_map_insert_int), Int32, (Ptr{Cvoid}, Int64, Ptr{Cvoid}), map_ptr, _check_i64(k), val_ptr)
            end
            _check(st, "map insert")
        end
    catch
        ccall(_sym(:morrow_value_free), Cvoid, (Ptr{Cvoid},), map_ptr)
        rethrow()
    end
    return map_ptr
end

function _from_c(ptr::Ptr{Cvoid})
    kind = ccall(_sym(:morrow_value_kind_get), Int32, (Ptr{Cvoid},), ptr)
    if kind == ValueKind.UNIT
        return nothing
    elseif kind == ValueKind.BOOL
        out = Ref{UInt8}(0)
        _check(ccall(_sym(:morrow_value_as_bool), Int32, (Ptr{Cvoid}, Ref{UInt8}), ptr, out), "as bool")
        return out[] != 0
    elseif kind == ValueKind.INT
        out = Ref{Int64}(0)
        _check(ccall(_sym(:morrow_value_as_int), Int32, (Ptr{Cvoid}, Ref{Int64}), ptr, out), "as int")
        return out[]
    elseif kind == ValueKind.FLOAT
        out = Ref{Float64}(0.0)
        _check(ccall(_sym(:morrow_value_as_float), Int32, (Ptr{Cvoid}, Ref{Float64}), ptr, out), "as float")
        return out[]
    elseif kind == ValueKind.STRING
        out = Ref{MorrowStr}(MorrowStr(C_NULL, 0))
        _check(ccall(_sym(:morrow_value_as_str), Int32, (Ptr{Cvoid}, Ref{MorrowStr}), ptr, out), "as str")
        return _from_morrow_str(out[])
    elseif kind == ValueKind.LIST
        len = Int(ccall(_sym(:morrow_value_len), Csize_t, (Ptr{Cvoid},), ptr))
        res = Vector{Any}(undef, len)
        for i in 0:(len - 1)
            elem = ccall(_sym(:morrow_value_list_get), Ptr{Cvoid}, (Ptr{Cvoid}, Csize_t), ptr, Csize_t(i))
            res[i + 1] = _from_c(elem)
        end
        return res
    elseif kind == ValueKind.MAP
        len = Int(ccall(_sym(:morrow_value_len), Csize_t, (Ptr{Cvoid},), ptr))
        key_kind = Ref{Int32}(0)
        int_key = Ref{Int64}(0)
        str_key = Ref{MorrowStr}(MorrowStr(C_NULL, 0))
        val_ptr = Ref{Ptr{Cvoid}}(C_NULL)
        if len == 0
            return Dict{Any, Any}()
        end
        pairs_list = Pair{Any, Any}[]
        is_str = false
        for i in 0:(len - 1)
            st = ccall(
                _sym(:morrow_value_map_entry),
                Int32,
                (Ptr{Cvoid}, Csize_t, Ref{Int32}, Ref{Int64}, Ref{MorrowStr}, Ref{Ptr{Cvoid}}),
                ptr, Csize_t(i), key_kind, int_key, str_key, val_ptr
            )
            _check(st, "map entry")
            if key_kind[] == ValueKind.STRING
                is_str = true
                push!(pairs_list, _from_morrow_str(str_key[]) => _from_c(val_ptr[]))
            else
                push!(pairs_list, int_key[] => _from_c(val_ptr[]))
            end
        end
        if is_str
            return Dict{String, Any}(String(k) => v for (k, v) in pairs_list)
        else
            return Dict{Int64, Any}(Int64(k) => v for (k, v) in pairs_list)
        end
    elseif kind == ValueKind.RECORD || kind == ValueKind.VARIANT
        len = Int(ccall(_sym(:morrow_value_len), Csize_t, (Ptr{Cvoid},), ptr))
        fields = Vector{Any}(undef, len)
        for i in 0:(len - 1)
            f = ccall(_sym(:morrow_value_field_get), Ptr{Cvoid}, (Ptr{Cvoid}, Csize_t), ptr, Csize_t(i))
            fields[i + 1] = _from_c(f)
        end
        tname_ref = Ref{MorrowStr}(MorrowStr(C_NULL, 0))
        _check(ccall(_sym(:morrow_value_type_name), Int32, (Ptr{Cvoid}, Ref{MorrowStr}), ptr, tname_ref), "type name")
        tname = _from_morrow_str(tname_ref[])
        if kind == ValueKind.RECORD
            return Record(tname, fields)
        else
            vname_ref = Ref{MorrowStr}(MorrowStr(C_NULL, 0))
            _check(ccall(_sym(:morrow_value_variant_name), Int32, (Ptr{Cvoid}, Ref{MorrowStr}), ptr, vname_ref), "variant name")
            return Variant(tname, _from_morrow_str(vname_ref[]), fields)
        end
    else
        throw(MorrowError(Status.INTERNAL, "unknown value kind $(kind)"))
    end
end

function _take_value(ptr::Ptr{Cvoid})
    try
        return _from_c(ptr)
    finally
        if ptr != C_NULL
            ccall(_sym(:morrow_value_free), Cvoid, (Ptr{Cvoid},), ptr)
        end
    end
end

function canonical(value)::String
    ptr = _to_c(value)
    try
        buf = Ref{Ptr{Cvoid}}(C_NULL)
        st = ccall(_sym(:morrow_value_format_canonical), Int32, (Ptr{Cvoid}, Ref{Ptr{Cvoid}}), ptr, buf)
        _check(st, "format canonical")
        return _take_buffer_string(buf[])
    finally
        ccall(_sym(:morrow_value_free), Cvoid, (Ptr{Cvoid},), ptr)
    end
end

# ---------------------------------------------------------------------------
# Handles & core API
# ---------------------------------------------------------------------------

abi_version()::UInt32 = ccall(_sym(:morrow_abi_version), UInt32, ())

function _take_trap(trap::Ptr{Cvoid})::TrapError
    try
        kind = ccall(_sym(:morrow_trap_kind_get), Int32, (Ptr{Cvoid},), trap)
        msg = _from_morrow_str(ccall(_sym(:morrow_trap_message), MorrowStr, (Ptr{Cvoid},), trap))
        json = _from_morrow_str(ccall(_sym(:morrow_trap_json), MorrowStr, (Ptr{Cvoid},), trap))
        raw_stats = ccall(_sym(:morrow_trap_stats), MorrowStats, (Ptr{Cvoid},), trap)
        return TrapError(kind, msg, json, Stats(raw_stats.fuel_used, raw_stats.mem_peak))
    finally
        if trap != C_NULL
            ccall(_sym(:morrow_trap_free), Cvoid, (Ptr{Cvoid},), trap)
        end
    end
end

mutable struct Program
    ptr::Ptr{Cvoid}
    function Program(ptr::Ptr{Cvoid})
        ptr == C_NULL && throw(MorrowError(Status.INTERNAL, "Program: allocation failed"))
        obj = new(ptr)
        finalizer(close, obj)
        return obj
    end
end

function Base.close(p::Program)
    if p.ptr != C_NULL
        ptr = p.ptr
        p.ptr = C_NULL
        ccall(_sym(:morrow_program_free), Cvoid, (Ptr{Cvoid},), ptr)
    end
    return nothing
end

function _raw(p::Program)::Ptr{Cvoid}
    p.ptr == C_NULL && throw(MorrowError(Status.INVALID_ARG, "Program is closed"))
    return p.ptr
end

function load_program(image::Vector{UInt8})::Program
    out = Ref{Ptr{Cvoid}}(C_NULL)
    GC.@preserve image begin
        ptr = isempty(image) ? Ptr{UInt8}(C_NULL) : pointer(image)
        st = ccall(_sym(:morrow_program_load), Int32, (Ptr{UInt8}, Csize_t, Ref{Ptr{Cvoid}}), ptr, Csize_t(length(image)), out)
    end
    _check(st, "load program")
    return Program(out[])
end

function encode(p::Program)::Vector{UInt8}
    buf = Ref{Ptr{Cvoid}}(C_NULL)
    st = ccall(_sym(:morrow_program_encode), Int32, (Ptr{Cvoid}, Ref{Ptr{Cvoid}}), _raw(p), buf)
    _check(st, "encode program")
    return _take_buffer_bytes(buf[])
end

logical_size(p::Program)::UInt64 =
    ccall(_sym(:morrow_program_logical_size), UInt64, (Ptr{Cvoid},), _raw(p))

function schema_json(p::Program)::String
    buf = Ref{Ptr{Cvoid}}(C_NULL)
    st = ccall(_sym(:morrow_program_schema_json), Int32, (Ptr{Cvoid}, Ref{Ptr{Cvoid}}), _raw(p), buf)
    _check(st, "schema json")
    return _take_buffer_string(buf[])
end

function export_reaches_json(p::Program, export_name::AbstractString)::String
    buf = Ref{Ptr{Cvoid}}(C_NULL)
    st = _with_str(export_name) do ename
        ccall(_sym(:morrow_program_reaches_json), Int32, (Ptr{Cvoid}, MorrowStr, Ref{Ptr{Cvoid}}), _raw(p), ename, buf)
    end
    _check(st, "reaches $(export_name)")
    return _take_buffer_string(buf[])
end

function replay_json(p::Program, transcript_json::AbstractString)::String
    buf = Ref{Ptr{Cvoid}}(C_NULL)
    st = _with_str(transcript_json) do tj
        ccall(_sym(:morrow_replay_json), Int32, (Ptr{Cvoid}, MorrowStr, Ref{Ptr{Cvoid}}), _raw(p), tj, buf)
    end
    if st != Status.OK
        detail = _from_morrow_str(ccall(_sym(:morrow_last_error), MorrowStr, ()))
        ctx = isempty(detail) ? "replay" : "replay ($(detail))"
        _check(st, ctx)
    end
    return _take_buffer_string(buf[])
end

# ---------------------------------------------------------------------------
# SourceSet
# ---------------------------------------------------------------------------

mutable struct SourceSet
    ptr::Ptr{Cvoid}
    function SourceSet()
        ptr = ccall(_sym(:morrow_sources_new), Ptr{Cvoid}, ())
        ptr == C_NULL && throw(MorrowError(Status.INTERNAL, "SourceSet: allocation failed"))
        obj = new(ptr)
        finalizer(close, obj)
        return obj
    end
end

function SourceSet(modules::AbstractDict)
    s = SourceSet()
    try
        for (name, text) in modules
            add!(s, name, text)
        end
    catch
        close(s)
        rethrow()
    end
    return s
end

function Base.close(s::SourceSet)
    if s.ptr != C_NULL
        ptr = s.ptr
        s.ptr = C_NULL
        ccall(_sym(:morrow_sources_free), Cvoid, (Ptr{Cvoid},), ptr)
    end
    return nothing
end

function _raw(s::SourceSet)::Ptr{Cvoid}
    s.ptr == C_NULL && throw(MorrowError(Status.INVALID_ARG, "SourceSet is closed"))
    return s.ptr
end

function add!(s::SourceSet, name::AbstractString, text::AbstractString)::SourceSet
    st = _with_str(name) do n
        _with_str(text) do t
            ccall(_sym(:morrow_sources_add), Int32, (Ptr{Cvoid}, MorrowStr, MorrowStr), _raw(s), n, t)
        end
    end
    _check(st, "add source $(name)")
    return s
end

function add!(s::SourceSet, name::AbstractString, raw_bytes::Vector{UInt8})::SourceSet
    st = _with_str(name) do n
        _with_bytes(raw_bytes) do t
            ccall(_sym(:morrow_sources_add), Int32, (Ptr{Cvoid}, MorrowStr, MorrowStr), _raw(s), n, t)
        end
    end
    _check(st, "add source $(name)")
    return s
end

function compile(s::SourceSet, root::AbstractString)::Program
    prog = Ref{Ptr{Cvoid}}(C_NULL)
    diags = Ref{Ptr{Cvoid}}(C_NULL)
    st = _with_str(root) do r
        ccall(
            _sym(:morrow_compile),
            Int32,
            (Ptr{Cvoid}, MorrowStr, Ref{Ptr{Cvoid}}, Ref{Ptr{Cvoid}}),
            _raw(s), r, prog, diags
        )
    end
    if st == Status.OK
        if diags[] != C_NULL
            ccall(_sym(:morrow_diagnostics_free), Cvoid, (Ptr{Cvoid},), diags[])
        end
        return Program(prog[])
    end
    if diags[] != C_NULL
        json = try
            _from_morrow_str(ccall(_sym(:morrow_diagnostics_json), MorrowStr, (Ptr{Cvoid},), diags[]))
        finally
            ccall(_sym(:morrow_diagnostics_free), Cvoid, (Ptr{Cvoid},), diags[])
        end
        throw(CompileError(json))
    end
    _check(st, "compile")
    throw(MorrowError(Status.INTERNAL, "compile: unreachable"))
end

# ---------------------------------------------------------------------------
# Linker & Instance
# ---------------------------------------------------------------------------

mutable struct Instance
    ptr::Ptr{Cvoid}
    hosts::Dict{String, Any}
    function Instance(ptr::Ptr{Cvoid}, hosts::Dict{String, Any})
        ptr == C_NULL && throw(MorrowError(Status.INTERNAL, "Instance: allocation failed"))
        obj = new(ptr, hosts)
        finalizer(close, obj)
        return obj
    end
end

function Base.close(inst::Instance)
    if inst.ptr != C_NULL
        ptr = inst.ptr
        inst.ptr = C_NULL
        ccall(_sym(:morrow_instance_free), Cvoid, (Ptr{Cvoid},), ptr)
    end
    return nothing
end

function _raw(inst::Instance)::Ptr{Cvoid}
    inst.ptr == C_NULL && throw(MorrowError(Status.INVALID_ARG, "Instance is closed"))
    return inst.ptr
end

mutable struct Linker
    ptr::Ptr{Cvoid}
    hosts::Dict{String, Any}
    function Linker()
        ptr = ccall(_sym(:morrow_linker_new), Ptr{Cvoid}, ())
        ptr == C_NULL && throw(MorrowError(Status.INTERNAL, "Linker: allocation failed"))
        obj = new(ptr, Dict{String, Any}())
        finalizer(close, obj)
        return obj
    end
end

function Base.close(l::Linker)
    if l.ptr != C_NULL
        ptr = l.ptr
        l.ptr = C_NULL
        ccall(_sym(:morrow_linker_free), Cvoid, (Ptr{Cvoid},), ptr)
    end
    return nothing
end

function _raw(l::Linker)::Ptr{Cvoid}
    l.ptr == C_NULL && throw(MorrowError(Status.INVALID_ARG, "Linker is closed"))
    return l.ptr
end

function defer!(l::Linker, qualified_name::AbstractString)::Linker
    st = _with_str(qualified_name) do qname
        ccall(_sym(:morrow_linker_defer), Int32, (Ptr{Cvoid}, MorrowStr), _raw(l), qname)
    end
    _check(st, "defer $(qualified_name)")
    return l
end

function bind!(l::Linker, qualified_name::AbstractString, fn)::Linker
    defer!(l, qualified_name)
    l.hosts[String(qualified_name)] = fn
    return l
end

function instantiate(l::Linker, program::Program)::Instance
    out = Ref{Ptr{Cvoid}}(C_NULL)
    st = ccall(
        _sym(:morrow_linker_instantiate),
        Int32,
        (Ptr{Cvoid}, Ptr{Cvoid}, Ref{Ptr{Cvoid}}),
        _raw(l), _raw(program), out
    )
    _check(st, "instantiate")
    return Instance(out[], copy(l.hosts))
end

# ---------------------------------------------------------------------------
# Virtual Machine
# ---------------------------------------------------------------------------

struct CallResult
    value::Any
    stats::Stats
end

struct StepDone
    value::Any
    stats::Stats
end

struct StepYielded end

struct StepHostCall
    name::String
    args::Vector{Any}
end

mutable struct Vm
    ptr::Ptr{Cvoid}
    function Vm()
        ptr = ccall(_sym(:morrow_vm_new), Ptr{Cvoid}, ())
        ptr == C_NULL && throw(MorrowError(Status.INTERNAL, "Vm: allocation failed"))
        obj = new(ptr)
        finalizer(close, obj)
        return obj
    end
end

function Base.close(vm::Vm)
    if vm.ptr != C_NULL
        ptr = vm.ptr
        vm.ptr = C_NULL
        ccall(_sym(:morrow_vm_free), Cvoid, (Ptr{Cvoid},), ptr)
    end
    return nothing
end

function _raw(vm::Vm)::Ptr{Cvoid}
    vm.ptr == C_NULL && throw(MorrowError(Status.INVALID_ARG, "Vm is closed"))
    return vm.ptr
end

function start!(vm::Vm, instance::Instance, export_name::AbstractString, args...; limits::Union{Limits, Nothing} = nothing)
    ptrs = _convert_all(args)
    trap = Ref{Ptr{Cvoid}}(C_NULL)
    c_lim = limits === nothing ? nothing : Ref(_c_limits(limits))
    st = try
        _with_str(export_name) do ename
            GC.@preserve ptrs c_lim begin
                arr = isempty(ptrs) ? Ptr{Ptr{Cvoid}}(C_NULL) : pointer(ptrs)
                lim_ptr = c_lim === nothing ? Ptr{MorrowLimits}(C_NULL) : Base.unsafe_convert(Ptr{MorrowLimits}, c_lim)
                ccall(
                    _sym(:morrow_vm_start),
                    Int32,
                    (Ptr{Cvoid}, Ptr{Cvoid}, MorrowStr, Ptr{Ptr{Cvoid}}, Csize_t, Ptr{MorrowLimits}, Ref{Ptr{Cvoid}}),
                    _raw(vm), _raw(instance), ename, arr, Csize_t(length(ptrs)), lim_ptr, trap
                )
            end
        end
    finally
        for p in ptrs
            ccall(_sym(:morrow_value_free), Cvoid, (Ptr{Cvoid},), p)
        end
    end
    if st == Status.TRAP && trap[] != C_NULL
        throw(_take_trap(trap[]))
    end
    _check(st, "start $(export_name)")
    return nothing
end

function resume!(vm::Vm, slice_fuel::Integer = UNLIMITED_SLICE)
    kind = Ref{Int32}(0)
    result = Ref{Ptr{Cvoid}}(C_NULL)
    trap = Ref{Ptr{Cvoid}}(C_NULL)
    stats = Ref{MorrowStats}(MorrowStats(0, 0))
    st = ccall(
        _sym(:morrow_vm_resume),
        Int32,
        (Ptr{Cvoid}, UInt64, Ref{Int32}, Ref{Ptr{Cvoid}}, Ref{Ptr{Cvoid}}, Ref{MorrowStats}),
        _raw(vm), UInt64(slice_fuel), kind, result, trap, stats
    )
    if st == Status.TRAP && trap[] != C_NULL
        throw(_take_trap(trap[]))
    end
    _check(st, "resume")
    if kind[] == 0
        s = stats[]
        return StepDone(_take_value(result[]), Stats(s.fuel_used, s.mem_peak))
    elseif kind[] == 1
        return StepYielded()
    elseif kind[] == 2
        return pending_call(vm)
    else
        throw(MorrowError(Status.INTERNAL, "unknown step kind $(kind[])"))
    end
end

function pending_call(vm::Vm)::StepHostCall
    name = Ref{MorrowStr}(MorrowStr(C_NULL, 0))
    args_ptr = Ref{Ptr{Ptr{Cvoid}}}(C_NULL)
    argc = Ref{Csize_t}(0)
    st = ccall(
        _sym(:morrow_vm_pending_call),
        Int32,
        (Ptr{Cvoid}, Ref{MorrowStr}, Ref{Ptr{Ptr{Cvoid}}}, Ref{Csize_t}),
        _raw(vm), name, args_ptr, argc
    )
    _check(st, "pending call")
    n = Int(argc[])
    vals = Vector{Any}(undef, n)
    base = args_ptr[]
    for i in 1:n
        vals[i] = _from_c(unsafe_load(base, i))
    end
    return StepHostCall(_from_morrow_str(name[]), vals)
end

function provide!(vm::Vm, value; host_fuel::Integer = UInt64(0))::Bool
    ptr = _to_c(value)
    # morrow_vm_provide consumes ptr even on failure.
    st = ccall(_sym(:morrow_vm_provide), Int32, (Ptr{Cvoid}, Ptr{Cvoid}, UInt64), _raw(vm), ptr, UInt64(host_fuel))
    if st == Status.TRAP
        return false
    end
    _check(st, "provide")
    return true
end

function provide_error!(vm::Vm, message::AbstractString)::Bool
    st = _with_str(message) do msg
        ccall(_sym(:morrow_vm_provide_error), Int32, (Ptr{Cvoid}, MorrowStr), _raw(vm), msg)
    end
    if st == Status.TRAP
        return false
    end
    _check(st, "provide error")
    return true
end

function cancel!(vm::Vm)
    if vm.ptr != C_NULL
        ccall(_sym(:morrow_vm_cancel), Cvoid, (Ptr{Cvoid},), vm.ptr)
    end
    return nothing
end

function set_recording!(vm::Vm, enabled::Bool)
    st = ccall(_sym(:morrow_vm_set_recording), Int32, (Ptr{Cvoid}, UInt8), _raw(vm), enabled ? UInt8(1) : UInt8(0))
    _check(st, "set recording")
    return nothing
end

function take_transcript_json!(vm::Vm)::Union{String, Nothing}
    buf = Ref{Ptr{Cvoid}}(C_NULL)
    st = ccall(_sym(:morrow_vm_take_transcript_json), Int32, (Ptr{Cvoid}, Ref{Ptr{Cvoid}}), _raw(vm), buf)
    if st == Status.NOT_FOUND
        return nothing
    end
    _check(st, "take transcript json")
    return _take_buffer_string(buf[])
end

function call_export(
    vm::Vm,
    instance::Instance,
    export_name::AbstractString,
    args...;
    limits::Union{Limits, Nothing} = nothing,
    slice_fuel::Integer = UNLIMITED_SLICE,
)::CallResult
    start!(vm, instance, export_name, args...; limits = limits)
    try
        while true
            step = resume!(vm, slice_fuel)
            if step isa StepDone
                return CallResult(step.value, step.stats)
            elseif step isa StepYielded
                continue
            elseif step isa StepHostCall
                fn = get(instance.hosts, step.name, nothing)
                if fn === nothing
                    provide_error!(vm, "no host function bound for $(step.name)")
                    continue
                end
                reply = try
                    fn(step.args...)
                catch e
                    if e isa HostCallError
                        provide_error!(vm, e.message)
                        continue
                    end
                    rethrow()
                end
                provide!(vm, reply)
            end
        end
    catch
        cancel!(vm)
        rethrow()
    end
end

function call_export(
    instance::Instance,
    export_name::AbstractString,
    args...;
    limits::Union{Limits, Nothing} = nothing,
    slice_fuel::Integer = UNLIMITED_SLICE,
)::CallResult
    vm = Vm()
    try
        return call_export(vm, instance, export_name, args...; limits = limits, slice_fuel = slice_fuel)
    finally
        close(vm)
    end
end

end # module Morrow
