"""Status codes, trap kinds, and the exception hierarchy."""

from __future__ import annotations

import enum
import json
from dataclasses import dataclass
from typing import Any


class Status(enum.IntEnum):
    """``morrow_status``."""

    OK = 0
    INVALID_ARG = 1
    COMPILE = 2
    LINK = 3
    TRAP = 4
    TYPE = 5
    NOT_FOUND = 6
    REENTRANT = 7
    BAD_BYTECODE = 8
    UTF8 = 9
    NON_FINITE = 10
    BAD_STATE = 11
    CHECKPOINT = 12
    CONFIG = 13
    INTERNAL = 255


class TrapKind(enum.IntEnum):
    """``morrow_trap_kind``."""

    NONE = 0
    OUT_OF_FUEL = 1
    OUT_OF_MEMORY = 2
    CALL_DEPTH_EXCEEDED = 3
    INTEGER_OVERFLOW = 4
    DIVISION_BY_ZERO = 5
    FLOAT_NOT_FINITE = 6
    INDEX_OUT_OF_BOUNDS = 7
    KEY_NOT_FOUND = 8
    HOST_ERROR = 9
    HOST_TYPE_MISMATCH = 10
    BAD_BYTECODE = 11
    ASSERTION_FAILED = 12


@dataclass(frozen=True)
class Stats:
    """Deterministic resource counters of one run."""

    fuel_used: int = 0
    mem_peak: int = 0


def _status(code: int) -> Status:
    try:
        return Status(code)
    except ValueError:
        return Status.INTERNAL


class MorrowError(Exception):
    """A failed Morrow operation. ``status`` is the C status code."""

    def __init__(self, status: int, message: str) -> None:
        super().__init__(message)
        self.status = _status(status)
        self.message = message


class CompileError(MorrowError):
    """Compilation failed. ``diagnostics`` is the parsed diagnostics JSON."""

    def __init__(self, diagnostics_json: str) -> None:
        super().__init__(Status.COMPILE, f"compile error: {diagnostics_json}")
        self.diagnostics_json = diagnostics_json
        self.diagnostics: Any = json.loads(diagnostics_json) if diagnostics_json else None


class TrapError(MorrowError):
    """A run trapped. The run has ended and the VM is idle again."""

    def __init__(self, kind: int, message: str, trap_json: str, stats: Stats) -> None:
        super().__init__(Status.TRAP, message)
        try:
            self.kind: TrapKind = TrapKind(kind)
        except ValueError:
            self.kind = TrapKind.NONE
        self.json = trap_json
        self.stats = stats


class ConfigError(MorrowError):
    """Strict configuration failed to compose or evaluate.

    ``kind`` is a stable category such as ``"unknown_field"``, ``"conflict"``,
    ``"out_of_range"``, ``"missing_value"`` or ``"domain"`` (the export returned
    ``Err``). ``path``, ``layer`` and ``previous_layer`` locate the failure when known.
    """

    def __init__(self, status: int, report: dict[str, Any]) -> None:
        message = str(report.get("message", ""))
        super().__init__(status, message)
        self.kind: str = str(report.get("kind", "other"))
        self.path: str | None = report.get("path")
        self.layer: str | None = report.get("layer")
        self.previous_layer: str | None = report.get("previous_layer")
        self.report = report


class HostCallError(MorrowError):
    """Raise this from a host function to fail its call with a HostError trap.

    Any other exception raised by a host function cancels the run and
    propagates to the caller unchanged.
    """

    def __init__(self, message: str) -> None:
        super().__init__(Status.TRAP, message)


def check(status: int, context: str) -> None:
    if status != Status.OK:
        code = _status(status)
        raise MorrowError(code, f"{context}: {code.name.lower()}")
