"""Conversion between Python values and Morrow value trees.

=============  ==============================================
Morrow         Python
=============  ==============================================
``Unit``       ``None``
``Bool``       ``bool``
``Int``        ``int`` (signed 64-bit; larger values raise ``OverflowError``)
``Float``      ``float`` (finite only; NaN and infinities raise ``ValueError``)
``String``     ``str``
``List<T>``    ``list`` (``tuple`` is accepted as input)
``Map<K, V>``  ``dict`` with all-``int`` or all-``str`` keys
record         :class:`Record`
enum variant   :class:`Variant` (see :class:`Option` and :class:`MorrowResult`)
=============  ==============================================

``None`` always means ``Unit``. ``Option::None`` is ``Option.none()``, a
:class:`Variant`, so the two never collide.
"""

from __future__ import annotations

import ctypes
import math
from ctypes import byref, c_bool, c_double, c_int64, c_void_p
from dataclasses import dataclass, field
from typing import Any

from . import _abi
from ._abi import MorrowStr, lib
from ._errors import MorrowError, Status, check

I64_MIN = -(2**63)
I64_MAX = 2**63 - 1

_UNIT, _BOOL, _INT, _FLOAT, _STRING, _LIST, _MAP, _RECORD, _VARIANT = range(9)


@dataclass
class Record:
    """A record value. ``type_name`` is ``"Point"`` for a type in the root
    module or ``"module.Point"`` otherwise. ``fields`` are in declaration order."""

    type_name: str
    fields: list[Any] = field(default_factory=list)


@dataclass
class Variant:
    """An enum variant, for example ``Variant("Shape", "Circle", [1.5])``."""

    type_name: str
    variant_name: str
    fields: list[Any] = field(default_factory=list)


class Option:
    """Constructors for the built-in ``Option<T>``."""

    @staticmethod
    def some(value: Any) -> Variant:
        return Variant("Option", "Some", [value])

    @staticmethod
    def none() -> Variant:
        return Variant("Option", "None", [])


class MorrowResult:
    """Constructors for the built-in ``Result<T, E>``."""

    @staticmethod
    def ok(value: Any) -> Variant:
        return Variant("Result", "Ok", [value])

    @staticmethod
    def err(error: Any) -> Variant:
        return Variant("Result", "Err", [error])


# ---------------------------------------------------------------------------
# Python -> Morrow
# ---------------------------------------------------------------------------


def _owned(status: int, out: c_void_p, context: str) -> int:
    check(status, context)
    if not out.value:
        raise MorrowError(Status.INTERNAL, f"{context}: null value")
    return out.value


def _check_int(value: int) -> int:
    if not I64_MIN <= value <= I64_MAX:
        raise OverflowError(f"{value} does not fit in a signed 64-bit Morrow Int")
    return value


def _convert_all(values: list[Any]) -> list[int]:
    """Convert every value; on failure free the ones already converted."""
    ptrs: list[int] = []
    try:
        for v in values:
            ptrs.append(to_c(v))
    except BaseException:
        for p in ptrs:
            lib.morrow_value_free(p)
        raise
    return ptrs


def _array(ptrs: list[int]) -> Any:
    if not ptrs:
        return None
    return (c_void_p * len(ptrs))(*ptrs)


def to_c(value: Any) -> int:
    """Convert ``value`` into a new owned ``morrow_value*``."""
    if value is None:
        return lib.morrow_value_unit()
    # bool is a subclass of int, so it must be checked first.
    if isinstance(value, bool):
        return lib.morrow_value_bool(value)
    if isinstance(value, int):
        return lib.morrow_value_int(_check_int(value))
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError(f"Morrow Float must be finite, got {value!r}")
        out = c_void_p()
        return _owned(lib.morrow_value_float(value, byref(out)), out, "float")
    if isinstance(value, str):
        data = value.encode("utf-8")
        out = c_void_p()
        return _owned(lib.morrow_value_string(_abi.to_str(data), byref(out)), out, "string")
    if isinstance(value, (list, tuple)):
        ptr = lib.morrow_value_list_new()
        try:
            for item in value:
                check(lib.morrow_value_list_push(ptr, to_c(item)), "list push")
        except BaseException:
            lib.morrow_value_free(ptr)
            raise
        return ptr
    if isinstance(value, dict):
        return _map_to_c(value)
    if isinstance(value, Record):
        ptrs = _convert_all(list(value.fields))
        name = value.type_name.encode("utf-8")
        out = c_void_p()
        status = lib.morrow_value_record_new(_abi.to_str(name), _array(ptrs), len(ptrs), byref(out))
        return _owned(status, out, f"record {value.type_name}")
    if isinstance(value, Variant):
        ptrs = _convert_all(list(value.fields))
        type_name = value.type_name.encode("utf-8")
        variant_name = value.variant_name.encode("utf-8")
        out = c_void_p()
        status = lib.morrow_value_variant_new(
            _abi.to_str(type_name), _abi.to_str(variant_name), _array(ptrs), len(ptrs), byref(out)
        )
        return _owned(status, out, f"variant {value.type_name}::{value.variant_name}")
    raise TypeError(f"cannot convert {type(value).__name__} to a Morrow value")


def _map_to_c(value: dict[Any, Any]) -> int:
    keys = list(value)
    if any(isinstance(k, bool) or not isinstance(k, (int, str)) for k in keys):
        raise TypeError("Morrow map keys must be int or str")
    if keys and len({type(k) for k in keys}) > 1:
        raise TypeError("Morrow map keys must all be int or all be str")
    ptr = lib.morrow_value_map_new()
    try:
        for k, v in value.items():
            if isinstance(k, str):
                key = k.encode("utf-8")
                check(lib.morrow_value_map_insert_str(ptr, _abi.to_str(key), to_c(v)), "map insert")
            else:
                check(lib.morrow_value_map_insert_int(ptr, _check_int(k), to_c(v)), "map insert")
    except BaseException:
        lib.morrow_value_free(ptr)
        raise
    return ptr


# ---------------------------------------------------------------------------
# Morrow -> Python
# ---------------------------------------------------------------------------


def _text(fn: Any, ptr: int, context: str) -> str:
    out = MorrowStr()
    check(fn(ptr, byref(out)), context)
    return _abi.from_str(out).decode("utf-8")


def from_c(ptr: int) -> Any:
    """Copy the (borrowed) value at ``ptr`` into Python."""
    kind = lib.morrow_value_kind_get(ptr)
    if kind == _UNIT:
        return None
    if kind == _BOOL:
        b = c_bool()
        check(lib.morrow_value_as_bool(ptr, byref(b)), "as bool")
        return bool(b.value)
    if kind == _INT:
        n = c_int64()
        check(lib.morrow_value_as_int(ptr, byref(n)), "as int")
        return int(n.value)
    if kind == _FLOAT:
        f = c_double()
        check(lib.morrow_value_as_float(ptr, byref(f)), "as float")
        return float(f.value)
    if kind == _STRING:
        return _text(lib.morrow_value_as_str, ptr, "as str")
    length = lib.morrow_value_len(ptr)
    if kind == _LIST:
        return [from_c(lib.morrow_value_list_get(ptr, i)) for i in range(length)]
    if kind == _MAP:
        result: dict[Any, Any] = {}
        key_kind = ctypes.c_int()
        int_key = c_int64()
        str_key = MorrowStr()
        val = c_void_p()
        for i in range(length):
            check(
                lib.morrow_value_map_entry(
                    ptr, i, byref(key_kind), byref(int_key), byref(str_key), byref(val)
                ),
                "map entry",
            )
            key: Any
            if key_kind.value == _STRING:
                key = _abi.from_str(str_key).decode("utf-8")
            else:
                key = int(int_key.value)
            result[key] = from_c(val.value)
        return result
    if kind in (_RECORD, _VARIANT):
        fields = [from_c(lib.morrow_value_field_get(ptr, i)) for i in range(length)]
        type_name = _text(lib.morrow_value_type_name, ptr, "type name")
        if kind == _RECORD:
            return Record(type_name, fields)
        variant_name = _text(lib.morrow_value_variant_name, ptr, "variant name")
        return Variant(type_name, variant_name, fields)
    raise MorrowError(Status.INTERNAL, f"unknown value kind {kind}")


def take(ptr: int) -> Any:
    """Copy an owned value into Python and free it."""
    try:
        return from_c(ptr)
    finally:
        lib.morrow_value_free(ptr)


def canonical(value: Any) -> str:
    """Morrow's canonical printable form of ``value``, for example ``Point(1, 0.5)``."""
    ptr = to_c(value)
    try:
        buf = c_void_p()
        check(lib.morrow_value_format_canonical(ptr, byref(buf)), "format canonical")
        return take_buffer(buf.value).decode("utf-8")
    finally:
        lib.morrow_value_free(ptr)


def take_buffer(buf: int | None) -> bytes:
    """Copy an owned ``morrow_buffer`` into bytes and free it."""
    if not buf:
        return b""
    try:
        view = lib.morrow_buffer_bytes(buf)
        if not view.ptr or view.len == 0:
            return b""
        return ctypes.string_at(view.ptr, view.len)
    finally:
        lib.morrow_buffer_free(buf)
