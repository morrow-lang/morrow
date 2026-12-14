"""Measure two cold Morrow CLIs on the comparison suite's fleet planner."""
import argparse
import json
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from paired import reduction
from comparison.run import MORROW_FUEL, MORROW_MEMORY, WORKLOADS_DIR, generate_layers, oracle_fleet_plan


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", default=31, type=int)
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("paired quartiles require at least two rounds")
    with tempfile.TemporaryDirectory() as tmp:
        for size in (0, 16, 128, 512, 1024):
            layers = generate_layers(size)
            expected = oracle_fleet_plan(list(layers))
            command = ["config", "eval", "--strict", "--fuel", MORROW_FUEL, "--memory", MORROW_MEMORY]
            for i, layer in enumerate(layers):
                path = Path(tmp) / f"{i}.json"
                path.write_text(json.dumps(layer, separators=(",", ":")))
                command.extend(["--layer", path])
            command.append(WORKLOADS_DIR / "fleet.mr")
            timings = [[], []]
            reference = None
            for i in range(-4, args.rounds):
                for side in (i % 2, 1 - i % 2):
                    cli = (args.before, args.after)[side]
                    start = time.perf_counter_ns()
                    output = subprocess.check_output([cli, *command])
                    duration = time.perf_counter_ns() - start
                    if reference is None:
                        if json.loads(output) != expected:
                            raise ValueError(f"{size} services: oracle disagrees")
                        reference = output
                    if output != reference:
                        raise ValueError(f"{size} services: output differs for {cli}")
                    if i >= 0:
                        timings[side].append(duration / 1e6)
            a, b = map(statistics.median, timings)
            lo, mid, hi = reduction(*timings)
            print(f"{size:4d} services | {a:6.3f} ms | {b:6.3f} ms | {mid} [{lo}, {hi}]", flush=True)


if __name__ == "__main__":
    main()
