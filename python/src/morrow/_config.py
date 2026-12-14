"""Strict configuration: typed sparse layers over a pure export.

Needs a library built with ``cargo build -p morrow-ffi --features config``.
:func:`config_supported` reports whether the loaded library has it.
"""

from __future__ import annotations

import json
from collections.abc import Iterable, Mapping
from ctypes import byref, c_void_p
from dataclasses import dataclass
from typing import Any, Union

from . import _abi
from ._abi import MorrowConfigLayer, MorrowStats, lib
from ._errors import ConfigError, MorrowError, Stats, Status, check
from ._values import take, take_buffer

DENY_CONFLICTS = 1

_FORMATS = {"json": 0, "json-pretty": 1, "yaml": 2, "toml": 3, "kdl": 4}

LayerDoc = Union[str, bytes, Mapping[str, Any]]
Layers = Union[Mapping[str, LayerDoc], Iterable[tuple[str, LayerDoc]]]


def config_supported() -> bool:
    """Whether the loaded library was built with strict configuration."""
    return bool(_abi.has_config)


def _require() -> None:
    if not _abi.has_config:
        raise MorrowError(
            Status.NOT_FOUND,
            "strict configuration needs a library built with "
            "`cargo build -p morrow-ffi --features config`",
        )


def _last_error() -> str:
    return _abi.from_str(lib.morrow_last_error()).decode("utf-8", errors="replace")


def _raise(status: int, error_buf: int | None, context: str) -> None:
    """Raise the error for a failed call. Frees ``error_buf``."""
    report = take_buffer(error_buf)
    if report:
        raise ConfigError(status, json.loads(report))
    detail = _last_error()
    if status == Status.CONFIG:
        raise ConfigError(status, {"kind": "other", "message": detail})
    check(status, f"{context}: {detail}" if detail else context)


class _LayerArray:
    """Keeps encoded layer bytes alive for one call."""

    def __init__(self, layers: Layers | None) -> None:
        items: Iterable[tuple[str, LayerDoc]]
        if layers is None:
            items = ()
        elif isinstance(layers, Mapping):
            items = layers.items()
        else:
            items = layers
        self._keep: list[bytes] = []
        structs = []
        remaining = 4 << 20
        for name, doc in items:
            if len(structs) >= 64:
                raise ConfigError(Status.CONFIG, {"kind": "limit", "message": "configuration exceeds 64 layers"})
            name_b = name.encode("utf-8")
            if isinstance(doc, bytes):
                doc_b = doc
            elif isinstance(doc, str):
                doc_b = doc.encode("utf-8")
            else:
                doc_b = json.dumps(doc, allow_nan=False).encode("utf-8")
            remaining -= len(name_b) + len(doc_b)
            if remaining < 0:
                raise ConfigError(Status.CONFIG, {"kind": "limit", "message": "configuration exceeds 4 MiB"})
            self._keep += [name_b, doc_b]
            structs.append(MorrowConfigLayer(_abi.to_str(name_b), _abi.to_str(doc_b)))
        self.count = len(structs)
        self.array = (MorrowConfigLayer * max(self.count, 1))(*structs)


@dataclass
class ConfigResult:
    """A composed and evaluated configuration."""

    value: Any
    text: str
    stats: Stats

    def json(self) -> Any:
        """Parse ``text``; valid only for the ``json`` and ``json-pretty`` formats."""
        return json.loads(self.text)


class ConfigProgram:
    """A configuration compiled once with its source defaults and bounds.

    Layers are applied in order, as a mapping of label to document or a sequence of
    ``(label, document)`` pairs. A document is JSON text or a JSON-compatible mapping
    of named export arguments. Records merge field by field; lists, maps, options and
    tagged values replace as a unit; omitted fields take the source defaults.
    """

    def __init__(self, ptr: int) -> None:
        self._ptr: int | None = ptr

    @classmethod
    def compile(cls, sources: Any, root: str) -> ConfigProgram:
        """Compile a :class:`morrow.SourceSet` (or a ``{name: text}`` mapping) from ``root``.
        Raises :class:`morrow.CompileError`."""
        _require()
        from . import CompileError, SourceSet

        owned = None
        if isinstance(sources, Mapping):
            owned = sources = SourceSet(dict(sources))
        try:
            root_b = root.encode("utf-8")
            out = c_void_p()
            diags = c_void_p()
            status = lib.morrow_config_compile(
                sources._p, _abi.to_str(root_b), byref(out), byref(diags)
            )
            if status == Status.OK:
                return cls(out.value or 0)
            if diags.value:
                try:
                    text = _abi.from_str(lib.morrow_diagnostics_json(diags.value)).decode("utf-8")
                finally:
                    lib.morrow_diagnostics_free(diags.value)
                raise CompileError(text)
            check(status, "compile config")
            raise MorrowError(Status.INTERNAL, "compile config: unreachable")
        finally:
            if owned is not None:
                owned.close()

    @property
    def _p(self) -> int:
        if self._ptr is None:
            raise MorrowError(Status.INVALID_ARG, "ConfigProgram is closed")
        return self._ptr

    def close(self) -> None:
        ptr, self._ptr = self._ptr, None
        if ptr:
            lib.morrow_config_free(ptr)

    def __enter__(self) -> ConfigProgram:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:  # pragma: no cover - interpreter shutdown
            pass

    def program(self) -> Any:
        """The compiled image as a :class:`morrow.Program` (shared, independently owned)."""
        from . import Program

        out = c_void_p()
        check(lib.morrow_config_program(self._p, byref(out)), "config program")
        return Program(out.value)

    def input_schema_json(self, export: str) -> str:
        """JSON Schema (draft 2020-12) of one complete input document for ``export``."""
        name = export.encode("utf-8")
        buf = c_void_p()
        status = lib.morrow_config_input_schema_json(self._p, _abi.to_str(name), byref(buf))
        if status != Status.OK:
            _raise(status, None, f"input schema {export}")
        return take_buffer(buf.value).decode("utf-8")

    def input_schema(self, export: str) -> dict[str, Any]:
        result: dict[str, Any] = json.loads(self.input_schema_json(export))
        return result

    def explain_json(
        self, export: str, layers: Layers | None, path: str, *, deny_conflicts: bool = False
    ) -> str:
        """Every write to the input leaf ``path`` (e.g. ``"web.port"``) as versioned JSON."""
        name = export.encode("utf-8")
        path_b = path.encode("utf-8")
        arr = _LayerArray(layers)
        out = c_void_p()
        err = c_void_p()
        status = lib.morrow_config_explain_json(
            self._p,
            _abi.to_str(name),
            arr.array,
            arr.count,
            DENY_CONFLICTS if deny_conflicts else 0,
            _abi.to_str(path_b),
            byref(out),
            byref(err),
        )
        if status != Status.OK:
            _raise(status, err.value, f"explain {export}")
        return take_buffer(out.value).decode("utf-8")

    def layer_effect(
        self, export: str, layers: Layers | None, layer: str, *, deny_conflicts: bool = False, limits: Any = None
    ) -> dict[str, Any]:
        """Compare both plans under the same limits, with and without one layer."""
        name = export.encode("utf-8")
        layer_b = layer.encode("utf-8")
        arr = _LayerArray(layers)
        c_limits = limits._c() if limits is not None else None
        out = c_void_p()
        err = c_void_p()
        status = lib.morrow_config_layer_effect_json(
            self._p,
            _abi.to_str(name),
            arr.array,
            arr.count,
            DENY_CONFLICTS if deny_conflicts else 0,
            _abi.to_str(layer_b),
            byref(c_limits) if c_limits is not None else None,
            byref(out),
            byref(err),
        )
        if status != Status.OK:
            _raise(status, err.value, f"explain {export}")
        result: dict[str, Any] = json.loads(take_buffer(out.value))
        return result

    def explain(
        self, export: str, layers: Layers | None, path: str, *, deny_conflicts: bool = False
    ) -> dict[str, Any]:
        """Parsed :meth:`explain_json`: ``{"path", "events": [{"kind", "source", "value"}]}``."""
        result: dict[str, Any] = json.loads(
            self.explain_json(export, layers, path, deny_conflicts=deny_conflicts)
        )
        return result

    def evaluate(
        self,
        export: str,
        layers: Layers | None = None,
        *,
        deny_conflicts: bool = False,
        limits: Any = None,
        format: str = "json",
    ) -> ConfigResult:
        """Compose ``layers`` and run the pure ``export`` under ``limits``.

        Raises :class:`morrow.ConfigError` for rejected input or an ``Err`` result,
        :class:`morrow.TrapError` when the run traps, and :class:`morrow.MorrowError`
        with status ``NOT_FOUND`` for an unknown export.
        """
        from . import _take_trap

        if format not in _FORMATS:
            raise ValueError(f"format must be one of {', '.join(_FORMATS)}")
        name = export.encode("utf-8")
        arr = _LayerArray(layers)
        c_limits = limits._c() if limits is not None else None
        text = c_void_p()
        value = c_void_p()
        stats = MorrowStats()
        trap = c_void_p()
        err = c_void_p()
        status = lib.morrow_config_evaluate(
            self._p,
            _abi.to_str(name),
            arr.array,
            arr.count,
            DENY_CONFLICTS if deny_conflicts else 0,
            byref(c_limits) if c_limits is not None else None,
            _FORMATS[format],
            byref(text),
            byref(value),
            byref(stats),
            byref(trap),
            byref(err),
        )
        if status == Status.TRAP and trap.value:
            take_buffer(err.value)
            raise _take_trap(trap.value)
        if status != Status.OK:
            _raise(status, err.value, f"evaluate {export}")
        result_text = take_buffer(text.value).decode("utf-8")
        return ConfigResult(
            take(value.value), result_text, Stats(int(stats.fuel_used), int(stats.mem_peak))
        )
