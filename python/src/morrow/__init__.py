"""Python bindings for Morrow, a small deterministic sandboxed language.

The binding uses only ``ctypes`` and talks to ``libmorrow_ffi`` through its
C99 ABI. Host functions stay in Python: :meth:`Linker.bind` declares the
extern deferred, and :meth:`Vm.call` / :meth:`Vm.call_async` drive the
stepped ABI and answer each deferred call with the bound callable.

Example::

    with SourceSet() as sources:
        sources.add("host", "pub extern fn lookup(key: String) -> Int\\n")
        sources.add("main", "import host\\npub fn f() -> Int { host.lookup(\\"a\\") }\\n")
        program = sources.compile("main")

    linker = Linker()
    linker.bind("host.lookup", lambda key: 42)
    instance = linker.instantiate(program)
    print(instance.call("f").value)  # 42

Handles are not thread-safe; use one :class:`Vm` per thread or task.
"""

from __future__ import annotations

import asyncio
import inspect
import json
from ctypes import byref, c_int, c_size_t, c_void_p, pointer
from dataclasses import dataclass, field
from typing import Any, Awaitable, Callable, Union

from . import _abi
from ._abi import ABI_VERSION, MorrowLimits, MorrowStats, MorrowStr, lib
from ._config import (
    CONFIG_SESSION_DEFAULT_BYTES,
    ConfigCacheStats,
    ConfigProgram,
    ConfigResult,
    ConfigSession,
    config_supported,
)
from ._errors import (
    CompileError,
    ConfigError,
    HostCallError,
    MorrowError,
    Stats,
    Status,
    TrapError,
    TrapKind,
    check,
)
from ._values import (
    I64_MAX,
    I64_MIN,
    MorrowResult,
    Option,
    Record,
    Variant,
    canonical,
    from_c,
    take,
    take_buffer,
    to_c,
)

__version__ = "0.2.0"

__all__ = [
    "ABI_VERSION",
    "CONFIG_SESSION_DEFAULT_BYTES",
    "UNLIMITED_SLICE",
    "CallResult",
    "CompileError",
    "ConfigCacheStats",
    "ConfigError",
    "ConfigProgram",
    "ConfigResult",
    "ConfigSession",
    "HostCallError",
    "HostFunction",
    "I64_MAX",
    "I64_MIN",
    "Instance",
    "Limits",
    "Linker",
    "MorrowError",
    "MorrowResult",
    "Option",
    "Program",
    "Record",
    "SourceSet",
    "Stats",
    "Status",
    "Step",
    "StepDone",
    "StepHostCall",
    "StepYielded",
    "TrapError",
    "TrapKind",
    "Variant",
    "Vm",
    "abi_version",
    "canonical",
    "config_supported",
]

UNLIMITED_SLICE = 2**64 - 1
"""A slice size that runs until the run finishes or calls the host."""

HostFunction = Callable[..., Union[Any, Awaitable[Any]]]


def abi_version() -> int:
    """The ABI version of the loaded library."""
    return int(lib.morrow_abi_version())


@dataclass(frozen=True)
class Limits:
    """Per-run resource budgets. The defaults match the library defaults."""

    fuel: int = 100_000
    memory_bytes: int = 1024 * 1024
    call_depth: int = 64

    def _c(self) -> MorrowLimits:
        return MorrowLimits(self.fuel, self.memory_bytes, self.call_depth)


@dataclass
class CallResult:
    """A finished run: its return value and resource counters."""

    value: Any
    stats: Stats


@dataclass
class StepDone:
    value: Any
    stats: Stats


@dataclass
class StepYielded:
    pass


@dataclass
class StepHostCall:
    """A deferred host call. ``name`` and ``args`` are Python copies."""

    name: str
    args: list[Any] = field(default_factory=list)


Step = Union[StepDone, StepYielded, StepHostCall]


def _stats(s: MorrowStats) -> Stats:
    return Stats(int(s.fuel_used), int(s.mem_peak))


def _take_trap(trap: int) -> TrapError:
    try:
        return TrapError(
            lib.morrow_trap_kind_get(trap),
            _abi.from_str(lib.morrow_trap_message(trap)).decode("utf-8"),
            _abi.from_str(lib.morrow_trap_json(trap)).decode("utf-8"),
            _stats(lib.morrow_trap_stats(trap)),
        )
    finally:
        lib.morrow_trap_free(trap)


class _Handle:
    """Owns one C handle and frees it on close, ``with`` exit, or collection."""

    _free: Callable[[int], None]

    def __init__(self, ptr: int | None) -> None:
        if not ptr:
            raise MorrowError(Status.INTERNAL, f"{type(self).__name__}: allocation failed")
        self._ptr: int | None = ptr

    @property
    def _p(self) -> int:
        if self._ptr is None:
            raise MorrowError(Status.INVALID_ARG, f"{type(self).__name__} is closed")
        return self._ptr

    def close(self) -> None:
        ptr, self._ptr = self._ptr, None
        if ptr:
            type(self)._free(ptr)

    def __enter__(self):  # type: ignore[no-untyped-def]
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:  # pragma: no cover - interpreter shutdown
            pass


# ---------------------------------------------------------------------------
# Compilation
# ---------------------------------------------------------------------------


class Program(_Handle):
    """An immutable compiled program."""

    _free = staticmethod(lib.morrow_program_free)

    @classmethod
    def load(cls, image: bytes) -> Program:
        """Decode and validate an MRBC bytecode image."""
        data = bytes(image)
        out = c_void_p()
        check(lib.morrow_program_load(data or None, len(data), byref(out)), "load program")
        return cls(out.value)

    def encode(self) -> bytes:
        """Serialize the program as an MRBC bytecode image."""
        buf = c_void_p()
        check(lib.morrow_program_encode(self._p, byref(buf)), "encode program")
        return take_buffer(buf.value)

    @property
    def logical_size(self) -> int:
        return int(lib.morrow_program_logical_size(self._p))

    def schema_json(self) -> str:
        """The canonical capability manifest as JSON text."""
        buf = c_void_p()
        check(lib.morrow_program_schema_json(self._p, byref(buf)), "schema json")
        return take_buffer(buf.value).decode("utf-8")

    def schema(self) -> dict[str, Any]:
        """The capability manifest: exports with the externs each may call,
        every extern, every user type, and the bytecode image's SHA-256."""
        result: dict[str, Any] = json.loads(self.schema_json())
        return result

    def export_reaches_json(self, export_name: str) -> str:
        """The sorted externs ``export_name`` can reach, as a JSON array."""
        name = export_name.encode("utf-8")
        buf = c_void_p()
        check(
            lib.morrow_program_reaches_json(self._p, _abi.to_str(name), byref(buf)),
            f"reaches {export_name}",
        )
        return take_buffer(buf.value).decode("utf-8")

    def export_reaches(self, export_name: str) -> list[str]:
        result: list[str] = json.loads(self.export_reaches_json(export_name))
        return result

    def verify_contract(self, contract_json: str) -> None:
        """Check the program against a ``morrow bindgen`` contract manifest
        (its ``CONTRACT_JSON``). Raises :class:`MorrowError` with status
        ``LINK`` naming the first violation, or ``INVALID_ARG`` for a
        malformed manifest."""
        raw = contract_json.encode("utf-8")
        status = lib.morrow_program_verify_contract_json(self._p, _abi.to_str(raw))
        if status != Status.OK:
            detail = _abi.from_str(lib.morrow_last_error()).decode("utf-8", errors="replace")
            check(status, f"verify contract: {detail}" if detail else "verify contract")

    def replay_json(self, transcript_json: str) -> str:
        """Replay a recorded transcript offline and return the JSON report."""
        raw = transcript_json.encode("utf-8")
        buf = c_void_p()
        status = lib.morrow_replay_json(self._p, _abi.to_str(raw), byref(buf))
        if status != Status.OK:
            detail = _abi.from_str(lib.morrow_last_error()).decode("utf-8", errors="replace")
            check(status, f"replay ({detail})" if detail else "replay")
        return take_buffer(buf.value).decode("utf-8")

    def replay(self, transcript_json: str) -> dict[str, Any]:
        """Replay a recorded transcript offline and return the parsed report."""
        result: dict[str, Any] = json.loads(self.replay_json(transcript_json))
        return result


class SourceSet(_Handle):
    """A set of named in-memory modules."""

    _free = staticmethod(lib.morrow_sources_free)

    def __init__(self, modules: dict[str, str] | None = None) -> None:
        super().__init__(lib.morrow_sources_new())
        for name, text in (modules or {}).items():
            self.add(name, text)

    def add(self, name: str, text: str | bytes) -> None:
        """Register module ``name``. ``bytes`` text must be valid UTF-8."""
        name_b = name.encode("utf-8")
        text_b = text if isinstance(text, bytes) else text.encode("utf-8")
        check(
            lib.morrow_sources_add(self._p, _abi.to_str(name_b), _abi.to_str(text_b)),
            f"add source {name}",
        )

    def compile(self, root: str) -> Program:
        """Compile starting at ``root``. Raises :class:`CompileError`."""
        root_b = root.encode("utf-8")
        program = c_void_p()
        diags = c_void_p()
        status = lib.morrow_compile(self._p, _abi.to_str(root_b), byref(program), byref(diags))
        if status == Status.OK:
            lib.morrow_diagnostics_free(diags.value)
            return Program(program.value)
        if diags.value:
            try:
                text = _abi.from_str(lib.morrow_diagnostics_json(diags.value)).decode("utf-8")
            finally:
                lib.morrow_diagnostics_free(diags.value)
            raise CompileError(text)
        check(status, "compile")
        raise MorrowError(Status.INTERNAL, "compile: unreachable")


# ---------------------------------------------------------------------------
# Linking
# ---------------------------------------------------------------------------


class Instance(_Handle):
    """A program linked against host functions."""

    _free = staticmethod(lib.morrow_instance_free)

    def __init__(self, ptr: int | None, hosts: dict[str, HostFunction]) -> None:
        super().__init__(ptr)
        self._hosts = hosts

    def host(self, name: str) -> HostFunction | None:
        return self._hosts.get(name)

    def call(
        self,
        export_name: str,
        *args: Any,
        limits: Limits | None = None,
        slice_fuel: int = UNLIMITED_SLICE,
    ) -> CallResult:
        """Run ``export_name`` on a fresh :class:`Vm`. See :meth:`Vm.call`."""
        with Vm() as vm:
            return vm.call(self, export_name, *args, limits=limits, slice_fuel=slice_fuel)

    async def call_async(
        self,
        export_name: str,
        *args: Any,
        limits: Limits | None = None,
        slice_fuel: int = UNLIMITED_SLICE,
    ) -> CallResult:
        """Run ``export_name`` on a fresh :class:`Vm`. See :meth:`Vm.call_async`."""
        with Vm() as vm:
            return await vm.call_async(
                self, export_name, *args, limits=limits, slice_fuel=slice_fuel
            )


class Linker(_Handle):
    """A registry of host functions."""

    _free = staticmethod(lib.morrow_linker_free)

    def __init__(self) -> None:
        super().__init__(lib.morrow_linker_new())
        self._hosts: dict[str, HostFunction] = {}

    def bind(self, qualified_name: str, fn: HostFunction | None = None) -> Any:
        """Bind ``fn`` to ``qualified_name`` (for example ``"host.lookup"``).

        ``fn`` receives the call's arguments as Python values and returns the
        reply. It may be an ``async def`` function when the program runs with
        :meth:`Vm.call_async`. Raise :class:`HostCallError` to fail the call
        with a HostError trap. Without ``fn``, ``bind`` returns a decorator.
        """
        if fn is None:

            def decorator(f: HostFunction) -> HostFunction:
                self.bind(qualified_name, f)
                return f

            return decorator
        if not callable(fn):
            raise TypeError("host function must be callable")
        self.defer(qualified_name)
        self._hosts[qualified_name] = fn
        return fn

    def defer(self, qualified_name: str) -> None:
        """Declare ``qualified_name`` deferred without a Python function. A
        stepped run stops with :class:`StepHostCall` when the program calls it."""
        name = qualified_name.encode("utf-8")
        check(lib.morrow_linker_defer(self._p, _abi.to_str(name)), f"defer {qualified_name}")

    def instantiate(self, program: Program) -> Instance:
        out = c_void_p()
        check(lib.morrow_linker_instantiate(self._p, program._p, byref(out)), "instantiate")
        return Instance(out.value, dict(self._hosts))


# ---------------------------------------------------------------------------
# Execution
# ---------------------------------------------------------------------------


class _Args:
    """Owned C copies of call arguments, freed after the call borrows them."""

    def __init__(self, values: tuple[Any, ...]) -> None:
        self.ptrs: list[int] = []
        try:
            for v in values:
                self.ptrs.append(to_c(v))
        except BaseException:
            self.free()
            raise
        self.array = (c_void_p * len(self.ptrs))(*self.ptrs) if self.ptrs else None

    def free(self) -> None:
        for p in self.ptrs:
            lib.morrow_value_free(p)
        self.ptrs = []


class Vm(_Handle):
    """A reusable virtual machine with at most one active run."""

    _free = staticmethod(lib.morrow_vm_free)

    def __init__(self) -> None:
        super().__init__(lib.morrow_vm_new())

    # -- raw stepped API ---------------------------------------------------

    def start(
        self, instance: Instance, export_name: str, *args: Any, limits: Limits | None = None
    ) -> None:
        """Begin a stepped run without executing any instruction. The fuel
        limit covers the whole run."""
        name = export_name.encode("utf-8")
        c_limits = limits._c() if limits is not None else None
        trap = c_void_p()
        owned = _Args(args)
        try:
            status = lib.morrow_vm_start(
                self._p,
                instance._p,
                _abi.to_str(name),
                owned.array,
                len(owned.ptrs),
                pointer(c_limits) if c_limits is not None else None,
                byref(trap),
            )
        finally:
            owned.free()
        if status == Status.TRAP and trap.value:
            raise _take_trap(trap.value)
        check(status, f"start {export_name}")

    def resume(self, slice_fuel: int = UNLIMITED_SLICE) -> Step:
        """Run until the run finishes, calls a deferred extern, or has used at
        least ``slice_fuel`` fuel in this slice. Raises :class:`TrapError`
        when the run traps, including a trap caused by the previous provide."""
        kind = c_int()
        result = c_void_p()
        trap = c_void_p()
        stats = MorrowStats()
        status = lib.morrow_vm_resume(
            self._p, slice_fuel, byref(kind), byref(result), byref(trap), byref(stats)
        )
        if status == Status.TRAP and trap.value:
            raise _take_trap(trap.value)
        check(status, "resume")
        if kind.value == 0:
            return StepDone(take(result.value), _stats(stats))
        if kind.value == 1:
            return StepYielded()
        return self.pending_call()

    def pending_call(self) -> StepHostCall:
        """Copy the pending deferred call out of the VM."""
        name = MorrowStr()
        args = _abi.c_handle_p()
        argc = c_size_t()
        check(lib.morrow_vm_pending_call(self._p, byref(name), byref(args), byref(argc)), "pending call")
        values = [from_c(args[i]) for i in range(argc.value)]
        return StepHostCall(_abi.from_str(name).decode("utf-8"), values)

    def provide(self, value: Any, host_fuel: int = 0) -> bool:
        """Answer the pending call with ``value``.

        Returns ``False`` when the reply made the run trap (for example a reply
        of the wrong type); the next :meth:`resume` raises the trap.
        """
        ptr = to_c(value)
        # morrow_vm_provide consumes the value even when it fails.
        status = lib.morrow_vm_provide(self._p, ptr, host_fuel)
        if status == Status.TRAP:
            return False
        check(status, "provide")
        return True

    def provide_error(self, message: str) -> bool:
        """Fail the pending call with a HostError trap carrying ``message``.
        Returns ``False``; the next :meth:`resume` raises the trap."""
        msg = message.encode("utf-8")
        status = lib.morrow_vm_provide_error(self._p, _abi.to_str(msg))
        if status == Status.TRAP:
            return False
        check(status, "provide error")
        return True

    def cancel(self) -> None:
        """Abandon the active run, if any. The VM is idle afterwards."""
        if self._ptr:
            lib.morrow_vm_cancel(self._ptr)

    def set_recording(self, enabled: bool) -> None:
        """Enable or disable flight recording for subsequent runs on this VM."""
        check(lib.morrow_vm_set_recording(self._p, bool(enabled)), "set recording")

    def take_transcript_json(self) -> str | None:
        """Take the latest completed transcript JSON, or ``None`` if none is stored."""
        buf = c_void_p()
        status = lib.morrow_vm_take_transcript_json(self._p, byref(buf))
        if status == Status.NOT_FOUND:
            return None
        check(status, "take transcript json")
        return take_buffer(buf.value).decode("utf-8")

    # -- driven calls ------------------------------------------------------

    def call(
        self,
        instance: Instance,
        export_name: str,
        *args: Any,
        limits: Limits | None = None,
        slice_fuel: int = UNLIMITED_SLICE,
    ) -> CallResult:
        """Run ``export_name`` to completion, answering deferred calls with the
        functions bound on the instance's linker.

        Raises :class:`TrapError` on a trap. An exception other than
        :class:`HostCallError` from a host function cancels the run and
        propagates. ``slice_fuel`` bounds each internal resume; results are the
        same for any slice size.
        """
        self.start(instance, export_name, *args, limits=limits)
        try:
            while True:
                step = self.resume(slice_fuel)
                if isinstance(step, StepDone):
                    return CallResult(step.value, step.stats)
                if isinstance(step, StepHostCall):
                    self._answer(instance, step, _sync_reply)
        except BaseException:
            self.cancel()
            raise

    async def call_async(
        self,
        instance: Instance,
        export_name: str,
        *args: Any,
        limits: Limits | None = None,
        slice_fuel: int = UNLIMITED_SLICE,
    ) -> CallResult:
        """Like :meth:`call`, but awaits ``async def`` host functions and gives
        the event loop a turn after every yielded slice."""
        self.start(instance, export_name, *args, limits=limits)
        try:
            while True:
                step = self.resume(slice_fuel)
                if isinstance(step, StepDone):
                    return CallResult(step.value, step.stats)
                if isinstance(step, StepYielded):
                    await asyncio.sleep(0)
                    continue
                fn = instance.host(step.name)
                if fn is None:
                    self.provide_error(f"no host function bound for {step.name}")
                    continue
                try:
                    reply = fn(*step.args)
                    if inspect.isawaitable(reply):
                        reply = await reply
                except HostCallError as exc:
                    self.provide_error(exc.message)
                    continue
                self.provide(reply)
        except BaseException:
            self.cancel()
            raise

    def _answer(self, instance: Instance, step: StepHostCall, reply_of: Callable[..., Any]) -> None:
        fn = instance.host(step.name)
        if fn is None:
            self.provide_error(f"no host function bound for {step.name}")
            return
        try:
            reply = reply_of(step.name, fn, step.args)
        except HostCallError as exc:
            self.provide_error(exc.message)
            return
        self.provide(reply)


def _sync_reply(name: str, fn: HostFunction, args: list[Any]) -> Any:
    reply = fn(*args)
    if inspect.isawaitable(reply):
        close = getattr(reply, "close", None)
        if close is not None:
            close()
        raise TypeError(f"host function {name} is async; run the program with call_async")
    return reply
