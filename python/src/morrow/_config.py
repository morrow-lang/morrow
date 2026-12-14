"""Strict configuration: typed sparse layers over a pure export.

Needs a library built with ``cargo build -p morrow-ffi --features config``.
:func:`config_supported` reports whether the loaded library has it.
"""

from __future__ import annotations

import json
from collections.abc import Iterable, Mapping
from ctypes import byref, c_bool, c_size_t, c_void_p, sizeof
from dataclasses import dataclass
from typing import Any, Union

from . import _abi
from ._abi import MorrowConfigCacheStats, MorrowConfigLayer, MorrowStats, lib
from ._errors import ConfigError, MorrowError, Stats, Status, check
from ._values import take, take_buffer

DENY_CONFLICTS = 1
CONFIG_SESSION_DEFAULT_BYTES = 16 << 20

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


def _require_session() -> None:
    if not _abi.has_config_session:
        raise MorrowError(
            Status.NOT_FOUND,
            "ConfigSession needs a library built with "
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


@dataclass(frozen=True)
class ConfigCacheStats:
    """Bounded cache counters and current occupancy for a :class:`ConfigSession`."""

    hits: int = 0
    misses: int = 0
    evictions: int = 0
    refused: int = 0
    oversized: int = 0
    cached_results: int = 0
    retained_bytes: int = 0


@dataclass
class ConfigResult:
    """A composed and evaluated configuration."""

    value: Any
    text: str
    stats: Stats
    cache_hit: bool = False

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

    def output_schema_json(self, export: str) -> str:
        """JSON Schema of a successful strict configuration result."""
        if not _abi.has_output_schema:
            raise MorrowError(Status.NOT_FOUND, "output schemas need a 1.4 config library")
        name = export.encode("utf-8")
        buf = c_void_p()
        status = lib.morrow_config_output_schema_json(self._p, _abi.to_str(name), byref(buf))
        if status != Status.OK:
            _raise(status, None, f"output schema {export}")
        return take_buffer(buf.value).decode("utf-8")

    def output_schema(self, export: str) -> dict[str, Any]:
        result: dict[str, Any] = json.loads(self.output_schema_json(export))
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

    def session(
        self, capacity: int = 0, *, max_bytes: int = CONFIG_SESSION_DEFAULT_BYTES
    ) -> ConfigSession:
        """Create a reusable :class:`ConfigSession` tied to this configuration."""
        return ConfigSession(self, capacity, max_bytes=max_bytes)


class ConfigSession:
    """Reusable pure configuration session with a bounded LRU result cache.

    Wraps Rust ``ConfigSession``: reuses one immutable program's execution plan and
    VM across calls. Cache keys compare the export, exact typed arguments, and all
    three limits (``fuel``, ``memory_bytes``, ``call_depth``). Only successful pure
    outcomes are cached; traps, domain errors, impure exports, and entries exceeding
    ``max_bytes`` are never retained.

    Use ``capacity=0`` to reuse the prepared VM without caching results.
    """

    def __init__(
        self,
        source: Any,
        capacity: int = 0,
        *,
        max_bytes: int = CONFIG_SESSION_DEFAULT_BYTES,
    ) -> None:
        _require_session()
        from . import Program

        for key, value in (("capacity", capacity), ("max_bytes", max_bytes)):
            if not isinstance(value, int) or isinstance(value, bool):
                raise TypeError(f"{key} must be an integer")
            if value < 0:
                raise ValueError(f"{key} must be non-negative")
            if value >= 1 << (8 * sizeof(c_size_t)):
                raise OverflowError(f"{key} exceeds size_t")
        out = c_void_p()
        if isinstance(source, ConfigProgram):
            status = lib.morrow_config_session_new(source._p, capacity, max_bytes, byref(out))
        elif isinstance(source, Program):
            status = lib.morrow_config_session_from_program(
                source._p, capacity, max_bytes, byref(out)
            )
        else:
            raise TypeError("source must be a ConfigProgram or Program")
        if status != Status.OK:
            _raise(status, None, "create config session")
        self._ptr: int | None = out.value or 0

    @classmethod
    def from_program(
        cls,
        program: Any,
        capacity: int = 0,
        *,
        max_bytes: int = CONFIG_SESSION_DEFAULT_BYTES,
    ) -> ConfigSession:
        """Create a session tied to a compiled :class:`morrow.Program` for :meth:`call`."""
        return cls(program, capacity, max_bytes=max_bytes)

    @property
    def _p(self) -> int:
        if self._ptr is None:
            raise MorrowError(Status.INVALID_ARG, "ConfigSession is closed")
        return self._ptr

    def close(self) -> None:
        ptr, self._ptr = self._ptr, None
        if ptr:
            lib.morrow_config_session_free(ptr)

    def __enter__(self) -> ConfigSession:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:  # pragma: no cover - interpreter shutdown
            pass

    def stats(self) -> ConfigCacheStats:
        """Return cumulative cache counters and current occupancy."""
        raw = MorrowConfigCacheStats()
        status = lib.morrow_config_session_stats(self._p, byref(raw))
        if status != Status.OK:
            _raise(status, None, "config session stats")
        return ConfigCacheStats(
            hits=int(raw.hits),
            misses=int(raw.misses),
            evictions=int(raw.evictions),
            refused=int(raw.refused),
            oversized=int(raw.oversized),
            cached_results=int(raw.cached_results),
            retained_bytes=int(raw.retained_bytes),
        )

    def clear(self) -> None:
        """Drop all cached entries and reset retained bytes to zero."""
        lib.morrow_config_session_clear(self._p)

    def evaluate(
        self,
        export: str,
        layers: Layers | None = None,
        *,
        deny_conflicts: bool = False,
        limits: Any = None,
        format: str = "json",
    ) -> ConfigResult:
        """Compose ``layers`` and run the pure ``export`` through this session's cache."""
        from . import _take_trap

        if format not in _FORMATS:
            raise ValueError(f"format must be one of {', '.join(_FORMATS)}")
        name = export.encode("utf-8")
        arr = _LayerArray(layers)
        c_limits = limits._c() if limits is not None else None
        text = c_void_p()
        value = c_void_p()
        stats = MorrowStats()
        hit = c_bool(False)
        trap = c_void_p()
        err = c_void_p()
        status = lib.morrow_config_session_evaluate(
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
            byref(hit),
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
            take(value.value),
            result_text,
            Stats(int(stats.fuel_used), int(stats.mem_peak)),
            cache_hit=bool(hit.value),
        )

    def call(
        self,
        export: str,
        *args: Any,
        limits: Any = None,
        format: str | None = None,
    ) -> ConfigResult:
        """Call the pure ``export`` with typed Python arguments through this session."""
        from . import _Args, _take_trap

        if format is not None and format not in _FORMATS:
            raise ValueError(f"format must be one of {', '.join(_FORMATS)}")
        name = export.encode("utf-8")
        c_limits = limits._c() if limits is not None else None
        text = c_void_p()
        value = c_void_p()
        stats = MorrowStats()
        hit = c_bool(False)
        trap = c_void_p()
        err = c_void_p()
        owned = _Args(args)
        try:
            status = lib.morrow_config_session_call(
                self._p,
                _abi.to_str(name),
                owned.array,
                len(owned.ptrs),
                byref(c_limits) if c_limits is not None else None,
                _FORMATS[format] if format is not None else 0,
                byref(text) if format is not None else None,
                byref(value),
                byref(stats),
                byref(hit),
                byref(trap),
                byref(err),
            )
        finally:
            owned.free()
        if status == Status.TRAP and trap.value:
            take_buffer(err.value)
            raise _take_trap(trap.value)
        if status != Status.OK:
            _raise(status, err.value, f"call {export}")
        result_text = take_buffer(text.value).decode("utf-8") if format is not None else ""
        return ConfigResult(
            take(value.value),
            result_text,
            Stats(int(stats.fuel_used), int(stats.mem_peak)),
            cache_hit=bool(hit.value),
        )
