"""{{name}}: a Python application that embeds Morrow plugins.

The host loads plugins/sample.mr through a transactional live reloader, calls it through the
typed bindings in src/bindings.py, and records every call as a replayable transcript in
traces/latest.json.

    python3 main.py            load the plugin, call it once, record the call
    python3 main.py --watch    keep running and reload the plugin whenever the file changes
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import morrow

from src import bindings

# The plugin this host loads and watches.
PLUGIN_PATH = "plugins/sample.mr"
# Module name of the plugin: its file stem, as `morrow replay` names it, so the transcripts
# this host records replay with the CLI.
PLUGIN_MODULE = "sample"
# The typed host interface the bindings were generated from.
INTERFACE_PATH = "interfaces/host.mr"
# Where every call is recorded.
LATEST_TRACE = "traces/latest.json"
# Budget of every call: the same values as [limits] in morrow.toml.
LIMITS = morrow.Limits(fuel=100_000, memory_bytes=1_048_576, call_depth=64)

# @@HOST@@


class Rejected(Exception):
    """A candidate failed a check. The previous generation keeps serving."""


@dataclass
class Active:
    """The plugin generation that currently serves calls."""

    generation: int
    program: morrow.Program
    instance: morrow.Instance

    def close(self) -> None:
        self.instance.close()
        self.program.close()


class Reloader:
    """Transactional live reloading: a candidate replaces the active plugin only after it
    compiles, matches the interface contract, stays inside the capability ceiling, and
    passes its own tests. If any step fails, the previous generation keeps serving."""

    def __init__(self, path: str) -> None:
        self.path = path
        self.fingerprint: str | None = None
        self.active: Active | None = None

    def reload(self) -> int | None:
        """The new generation, or None if the file is unchanged. Raises Rejected."""
        try:
            source = Path(self.path).read_text(encoding="utf-8")
        except OSError as err:
            raise Rejected(f"cannot read the plugin: {err}") from err
        fingerprint = hashlib.sha256(source.encode("utf-8")).hexdigest()
        if fingerprint == self.fingerprint:
            return None
        self.fingerprint = fingerprint
        program, instance = check_candidate(self.path, source)
        generation = 1 if self.active is None else self.active.generation + 1
        if self.active is not None:
            self.active.close()
        self.active = Active(generation, program, instance)
        return generation


def check_candidate(path: str, source: str) -> tuple[morrow.Program, morrow.Instance]:
    """Every check a candidate must pass before it may serve calls."""
    # The plugin first, then the interface: the order `morrow check` loads them in. The
    # program digest in every transcript depends on it.
    with morrow.SourceSet() as sources:
        sources.add(PLUGIN_MODULE, source)
        sources.add("host", Path(INTERFACE_PATH).read_text(encoding="utf-8"))
        # 1. Compile the production program.
        try:
            program = sources.compile(PLUGIN_MODULE)
        except morrow.CompileError as err:
            raise Rejected(f"does not compile: {err}") from err
    try:
        # 2. Its exports and externs must match the interface the bindings were generated from.
        try:
            bindings.verify(program)
        except morrow.MorrowError as err:
            raise Rejected(f"does not match {INTERFACE_PATH}: {err}") from err
        # 3. The export may only reach host functions inside this host's ceiling. The
        #    analysis reads the bytecode and runs nothing.
        denied = [name for name in program.export_reaches(EXPORT) if name not in CAPABILITY_CEILING]
        if denied:
            raise Rejected(f"`{EXPORT}` may call host functions outside this host's ceiling: {', '.join(denied)}")
        # 4. The plugin's own `test` blocks must pass, with their mocks, inside the sandbox.
        run_guest_tests(path)
        # 5. Link every extern to the host.
        return program, bindings.instantiate(program, Host())
    except BaseException:
        program.close()
        raise


def run_guest_tests(path: str) -> None:
    """Run the plugin's tests with `morrow test`, which the Python package does not expose.
    Set MORROW_CLI to use a morrow binary that is not on PATH."""
    cli = os.environ.get("MORROW_CLI", "morrow")
    try:
        done = subprocess.run(
            [cli, "test", "--json", "--lib", f"host={INTERFACE_PATH}", path],
            capture_output=True,
            text=True,
            check=False,
        )
        report = json.loads(done.stdout)
    except (OSError, ValueError) as err:
        raise Rejected(f"cannot run the plugin's tests with {cli}: {err}") from err
    failed = [test["name"] for test in report.get("tests", []) if not test.get("passed")]
    if failed or done.returncode != 0:
        raise Rejected(f"failing tests: {', '.join(failed)}")


def serve(active: Active) -> None:
    """Call the active plugin with the sample request and record the call."""
    with morrow.Vm() as vm:
        vm.set_recording(True)
        result = vm.call(active.instance, EXPORT, *sample_args(), limits=LIMITS)
        transcript = vm.take_transcript_json()
    print(f"generation {active.generation}: {describe(result.value)}")
    if transcript is not None:
        Path(LATEST_TRACE).parent.mkdir(parents=True, exist_ok=True)
        Path(LATEST_TRACE).write_text(transcript + "\n", encoding="utf-8")
        print(f"recorded {LATEST_TRACE}; replay it with `morrow replay {PLUGIN_PATH} {LATEST_TRACE}`")


def main() -> int:
    watch = "--watch" in sys.argv[1:]
    reloader = Reloader(PLUGIN_PATH)
    while True:
        try:
            generation = reloader.reload()
        except Rejected as why:
            keeping = f"\nkeeping generation {reloader.active.generation}" if reloader.active else ""
            print(f"rejected {PLUGIN_PATH}: {why}{keeping}", file=sys.stderr)
            generation = None
        if generation is not None and reloader.active is not None:
            print(f"loaded {PLUGIN_PATH} as generation {generation}")
            try:
                serve(reloader.active)
            except morrow.MorrowError as err:
                print(f"call failed: {err}", file=sys.stderr)
        if not watch:
            break
        time.sleep(0.5)
    if reloader.active is None:
        return 1
    reloader.active.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
