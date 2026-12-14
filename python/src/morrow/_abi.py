"""ctypes prototypes for the Morrow C99 ABI (c/include/morrow.h, ABI version 1).

The shared library is found in this order:

1. the path in the ``MORROW_LIB`` environment variable,
2. a library file next to this package (for wheels that bundle it),
3. ``ctypes.util.find_library("morrow_ffi")``,
4. the platform's default file name on the loader's search path.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import os
import sys
from ctypes import (
    POINTER,
    Structure,
    c_bool,
    c_char_p,
    c_double,
    c_int,
    c_int64,
    c_size_t,
    c_uint32,
    c_uint64,
    c_void_p,
)
from pathlib import Path

ABI_VERSION = 1


class MorrowStr(Structure):
    """``morrow_str``: a UTF-8 byte slice, passed by value, not NUL-terminated."""

    _fields_ = [("ptr", c_void_p), ("len", c_size_t)]


class MorrowBytes(Structure):
    """``morrow_bytes``: a borrowed byte slice."""

    _fields_ = [("ptr", c_void_p), ("len", c_size_t)]


class MorrowLimits(Structure):
    _fields_ = [("fuel", c_uint64), ("memory_bytes", c_uint64), ("call_depth", c_uint32)]


class MorrowStats(Structure):
    _fields_ = [("fuel_used", c_uint64), ("mem_peak", c_uint64)]


class MorrowConfigLayer(Structure):
    """``morrow_config_layer``: a named JSON layer, both views borrowed for one call."""

    _fields_ = [("name", MorrowStr), ("json", MorrowStr)]


class MorrowConfigCacheStats(Structure):
    """``morrow_config_cache_stats``: cache counters and current occupancy."""

    _fields_ = [
        ("hits", c_uint64),
        ("misses", c_uint64),
        ("evictions", c_uint64),
        ("refused", c_uint64),
        ("oversized", c_uint64),
        ("cached_results", c_uint64),
        ("retained_bytes", c_uint64),
    ]


# C enums are int-sized; every Morrow enum value is small and non-negative.
c_status = c_int
c_enum = c_int

# Opaque handles are plain pointers.
c_handle = c_void_p
c_handle_p = POINTER(c_void_p)


def to_str(data: bytes) -> MorrowStr:
    """Borrow ``data`` as a ``morrow_str``. Keep ``data`` alive for the call."""
    if not data:
        return MorrowStr(None, 0)
    return MorrowStr(ctypes.cast(c_char_p(data), c_void_p), len(data))


def from_str(s: MorrowStr) -> bytes:
    """Copy a borrowed ``morrow_str`` into Python bytes."""
    if not s.ptr or s.len == 0:
        return b""
    return ctypes.string_at(s.ptr, s.len)


def _default_names() -> list[str]:
    if sys.platform == "win32":
        return ["morrow_ffi.dll"]
    if sys.platform == "darwin":
        return ["libmorrow_ffi.dylib"]
    return ["libmorrow_ffi.so"]


def _load() -> ctypes.CDLL:
    # A platform wheel bundles the library in `morrow/_native/`; it always matches this package.
    package_dir = Path(__file__).resolve().parent
    for name in _default_names():
        bundled = package_dir / "_native" / name
        if bundled.is_file():
            return ctypes.CDLL(str(bundled))
    env = os.environ.get("MORROW_LIB")
    if env:
        return ctypes.CDLL(env)
    candidates: list[str] = [str(package_dir / n) for n in _default_names()]
    found = ctypes.util.find_library("morrow_ffi")
    if found:
        candidates.append(found)
    candidates.extend(_default_names())
    errors = []
    for candidate in candidates:
        if os.sep in candidate and not os.path.exists(candidate):
            continue
        try:
            return ctypes.CDLL(candidate)
        except OSError as exc:
            errors.append(f"{candidate}: {exc}")
    raise OSError(
        "could not load the Morrow shared library; build it with "
        "`cargo build -p morrow-ffi` and set MORROW_LIB to its path"
        + ("" if not errors else " (" + "; ".join(errors) + ")")
    )


# (name, restype, argtypes) for every function in morrow.h.
_PROTOTYPES: list[tuple[str, object, list[object]]] = [
    ("morrow_abi_version", c_uint32, []),
    # Buffers
    ("morrow_buffer_bytes", MorrowBytes, [c_handle]),
    ("morrow_buffer_free", None, [c_handle]),
    # Sources and compilation
    ("morrow_sources_new", c_handle, []),
    ("morrow_sources_add", c_status, [c_handle, MorrowStr, MorrowStr]),
    ("morrow_sources_free", None, [c_handle]),
    ("morrow_compile", c_status, [c_handle, MorrowStr, c_handle_p, c_handle_p]),
    ("morrow_program_load", c_status, [c_void_p, c_size_t, c_handle_p]),
    ("morrow_program_encode", c_status, [c_handle, c_handle_p]),
    ("morrow_program_logical_size", c_uint64, [c_handle]),
    ("morrow_program_schema_json", c_status, [c_handle, c_handle_p]),
    ("morrow_program_reaches_json", c_status, [c_handle, MorrowStr, c_handle_p]),
    ("morrow_replay_json", c_status, [c_handle, MorrowStr, c_handle_p]),
    ("morrow_program_verify_contract_json", c_status, [c_handle, MorrowStr]),
    ("morrow_last_error", MorrowStr, []),
    ("morrow_program_free", None, [c_handle]),
    # Diagnostics
    ("morrow_diagnostics_count", c_size_t, [c_handle]),
    ("morrow_diagnostics_json", MorrowStr, [c_handle]),
    ("morrow_diagnostics_free", None, [c_handle]),
    # Host callbacks. Declared for completeness only: this binding never calls
    # them and never passes a C function pointer. Host functions run through
    # morrow_linker_defer and the stepped API instead.
    ("morrow_call_charge_fuel", c_status, [c_handle, c_uint64]),
    ("morrow_call_set_error", None, [c_handle, MorrowStr]),
    ("morrow_linker_bind", c_status, [c_handle, MorrowStr, c_void_p, c_void_p, c_void_p]),
    # Linking
    ("morrow_linker_new", c_handle, []),
    ("morrow_linker_defer", c_status, [c_handle, MorrowStr]),
    ("morrow_linker_instantiate", c_status, [c_handle, c_handle, c_handle_p]),
    ("morrow_linker_free", None, [c_handle]),
    ("morrow_instance_free", None, [c_handle]),
    # Virtual machine
    ("morrow_vm_new", c_handle, []),
    ("morrow_vm_set_recording", c_status, [c_handle, c_bool]),
    ("morrow_vm_take_transcript_json", c_status, [c_handle, c_handle_p]),
    (
        "morrow_vm_call",
        c_status,
        [
            c_handle,
            c_handle,
            MorrowStr,
            c_handle_p,
            c_size_t,
            POINTER(MorrowLimits),
            c_handle_p,
            c_handle_p,
            POINTER(MorrowStats),
        ],
    ),
    (
        "morrow_vm_start",
        c_status,
        [c_handle, c_handle, MorrowStr, c_handle_p, c_size_t, POINTER(MorrowLimits), c_handle_p],
    ),
    (
        "morrow_vm_resume",
        c_status,
        [c_handle, c_uint64, POINTER(c_enum), c_handle_p, c_handle_p, POINTER(MorrowStats)],
    ),
    (
        "morrow_vm_pending_call",
        c_status,
        [c_handle, POINTER(MorrowStr), POINTER(c_handle_p), POINTER(c_size_t)],
    ),
    ("morrow_vm_provide", c_status, [c_handle, c_handle, c_uint64]),
    ("morrow_vm_provide_error", c_status, [c_handle, MorrowStr]),
    ("morrow_vm_cancel", None, [c_handle]),
    ("morrow_vm_free", None, [c_handle]),
    # Traps
    ("morrow_trap_kind_get", c_enum, [c_handle]),
    ("morrow_trap_message", MorrowStr, [c_handle]),
    ("morrow_trap_json", MorrowStr, [c_handle]),
    ("morrow_trap_stats", MorrowStats, [c_handle]),
    ("morrow_trap_free", None, [c_handle]),
    # Value construction
    ("morrow_value_unit", c_handle, []),
    ("morrow_value_bool", c_handle, [c_bool]),
    ("morrow_value_int", c_handle, [c_int64]),
    ("morrow_value_float", c_status, [c_double, c_handle_p]),
    ("morrow_value_string", c_status, [MorrowStr, c_handle_p]),
    ("morrow_value_list_new", c_handle, []),
    ("morrow_value_list_push", c_status, [c_handle, c_handle]),
    ("morrow_value_map_new", c_handle, []),
    ("morrow_value_map_insert_int", c_status, [c_handle, c_int64, c_handle]),
    ("morrow_value_map_insert_str", c_status, [c_handle, MorrowStr, c_handle]),
    ("morrow_value_record_new", c_status, [MorrowStr, c_handle_p, c_size_t, c_handle_p]),
    (
        "morrow_value_variant_new",
        c_status,
        [MorrowStr, MorrowStr, c_handle_p, c_size_t, c_handle_p],
    ),
    # Value inspection
    ("morrow_value_kind_get", c_enum, [c_handle]),
    ("morrow_value_as_bool", c_status, [c_handle, POINTER(c_bool)]),
    ("morrow_value_as_int", c_status, [c_handle, POINTER(c_int64)]),
    ("morrow_value_as_float", c_status, [c_handle, POINTER(c_double)]),
    ("morrow_value_as_str", c_status, [c_handle, POINTER(MorrowStr)]),
    ("morrow_value_len", c_size_t, [c_handle]),
    ("morrow_value_list_get", c_handle, [c_handle, c_size_t]),
    ("morrow_value_field_get", c_handle, [c_handle, c_size_t]),
    (
        "morrow_value_map_entry",
        c_status,
        [c_handle, c_size_t, POINTER(c_enum), POINTER(c_int64), POINTER(MorrowStr), c_handle_p],
    ),
    ("morrow_value_type_name", c_status, [c_handle, POINTER(MorrowStr)]),
    ("morrow_value_variant_name", c_status, [c_handle, POINTER(MorrowStr)]),
    ("morrow_value_format_canonical", c_status, [c_handle, c_handle_p]),
    ("morrow_value_free", None, [c_handle]),
]


# Strict configuration. Present only when the library is built with the `config`
# Cargo feature, so these are bound when found and never required.
_CONFIG_PROTOTYPES: list[tuple[str, object, list[object]]] = [
    ("morrow_config_compile", c_status, [c_handle, MorrowStr, c_handle_p, c_handle_p]),
    ("morrow_config_free", None, [c_handle]),
    ("morrow_config_program", c_status, [c_handle, c_handle_p]),
    ("morrow_config_input_schema_json", c_status, [c_handle, MorrowStr, c_handle_p]),
    (
        "morrow_config_explain_json",
        c_status,
        [
            c_handle,
            MorrowStr,
            POINTER(MorrowConfigLayer),
            c_size_t,
            c_uint32,
            MorrowStr,
            c_handle_p,
            c_handle_p,
        ],
    ),
    (
        "morrow_config_layer_effect_json",
        c_status,
        [
            c_handle,
            MorrowStr,
            POINTER(MorrowConfigLayer),
            c_size_t,
            c_uint32,
            MorrowStr,
            POINTER(MorrowLimits),
            c_handle_p,
            c_handle_p,
        ],
    ),
    (
        "morrow_config_evaluate",
        c_status,
        [
            c_handle,
            MorrowStr,
            POINTER(MorrowConfigLayer),
            c_size_t,
            c_uint32,
            POINTER(MorrowLimits),
            c_uint32,
            c_handle_p,
            c_handle_p,
            POINTER(MorrowStats),
            c_handle_p,
            c_handle_p,
        ],
    ),
]


_CONFIG_SESSION_PROTOTYPES: list[tuple[str, object, list[object]]] = [
    ("morrow_config_session_new", c_status, [c_handle, c_size_t, c_size_t, c_handle_p]),
    ("morrow_config_session_from_program", c_status, [c_handle, c_size_t, c_size_t, c_handle_p]),
    ("morrow_config_session_free", None, [c_handle]),
    (
        "morrow_config_session_stats",
        c_status,
        [c_handle, POINTER(MorrowConfigCacheStats)],
    ),
    ("morrow_config_session_clear", None, [c_handle]),
    (
        "morrow_config_session_evaluate",
        c_status,
        [
            c_handle,
            MorrowStr,
            POINTER(MorrowConfigLayer),
            c_size_t,
            c_uint32,
            POINTER(MorrowLimits),
            c_uint32,
            c_handle_p,
            c_handle_p,
            POINTER(MorrowStats),
            POINTER(c_bool),
            c_handle_p,
            c_handle_p,
        ],
    ),
    (
        "morrow_config_session_call",
        c_status,
        [
            c_handle,
            MorrowStr,
            c_handle_p,
            c_size_t,
            POINTER(MorrowLimits),
            c_uint32,
            c_handle_p,
            c_handle_p,
            POINTER(MorrowStats),
            POINTER(c_bool),
            c_handle_p,
            c_handle_p,
        ],
    ),
]


def _bind(cdll: ctypes.CDLL) -> ctypes.CDLL:
    for name, restype, argtypes in _PROTOTYPES:
        fn = getattr(cdll, name)
        fn.restype = restype
        fn.argtypes = argtypes
    return cdll


def _bind_optional(cdll: ctypes.CDLL, prototypes: list[tuple[str, object, list[object]]]) -> bool:
    """Bind every prototype, or none when the library lacks any of them."""
    if not all(hasattr(cdll, name) for name, _, _ in prototypes):
        return False
    for name, restype, argtypes in prototypes:
        fn = getattr(cdll, name)
        fn.restype = restype
        fn.argtypes = argtypes
    return True


lib = _bind(_load())
has_config = _bind_optional(lib, _CONFIG_PROTOTYPES)
has_output_schema = _bind_optional(lib, [
    ("morrow_config_output_schema_json", c_status, [c_handle, MorrowStr, c_handle_p]),
])
has_config_session = _bind_optional(lib, _CONFIG_SESSION_PROTOTYPES)

_found_version = lib.morrow_abi_version()
if _found_version != ABI_VERSION:
    raise ImportError(
        f"Morrow ABI version mismatch: this binding needs {ABI_VERSION}, "
        f"the loaded library reports {_found_version}"
    )
