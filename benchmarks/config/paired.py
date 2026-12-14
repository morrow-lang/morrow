"""Compare two directories of release binaries, keeping raw runs for inspection."""
import argparse
import csv
import json
import re
import statistics
import subprocess
from collections import defaultdict
from pathlib import Path


def parse(binary, output):
    rows = {}
    evidence = []
    if binary == "bench_morrow":
        for sample in json.loads(output)["samples"]:
            name = sample["workload"] + " " + sample["variant"]
            evidence.append((name, sample["output"]))
            rows[name] = [round(sample["p50_us"] * 1000)]
    else:
        size = ""
        for line in output.splitlines():
            if match := re.match(r"workers (\d+) RunStats", line):
                size = match[1]
            if match := re.fullmatch(r"(.+?) +(\d+) ns +(\d+) alloc +(\d+) realloc +(\d+) B", line):
                name, *counts = match.groups()
                if name in {"decode", "encode", "eval_pure_value", "prepared session"}:
                    name += " " + size
                if name.startswith("strict "):
                    size = name.split()[-1]
                if name.startswith("pure session "):
                    name += " " + size
                if name in rows:
                    raise ValueError(f"duplicate measurement {name}")
                rows[name] = list(map(int, counts))
            elif "VmHWM:" in line:
                rows["peak RSS (KiB)"] = [int(line.split()[-2])]
            else:
                evidence.append(line)
    if not rows:
        raise ValueError(f"no measurements from {binary}")
    return rows, evidence


def reduction(a, b):
    """Elapsed reduction within each alternating pair, then quartiles."""
    ratios = [1 - after / before for before, after in zip(a, b, strict=True) if before]
    if len(ratios) < 2:
        return ["n/a"] * 3
    return [f"{q:+.1%}" for q in statistics.quantiles(ratios, method="inclusive")]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("logs", type=Path)
    parser.add_argument("--rounds", default=7, type=int)
    parser.add_argument("--binaries", nargs="+", default=["bench_morrow", "config-host", "wide"])
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("paired quartiles require at least two rounds")
    args.logs.mkdir(exist_ok=True, parents=True)
    with (args.logs / "results.csv").open("w", newline="") as out:
        report = csv.writer(out, lineterminator="\n")
        report.writerow(["suite", "case", "units", "before", "after", "reduction_q1",
                         "reduction_median", "reduction_q3", "alloc_before", "alloc_after",
                         "realloc_before", "realloc_after", "bytes_before", "bytes_after"])
        for binary in args.binaries:
            compare(binary, args, report)


def compare(binary, args, report):
    reference = None
    samples = defaultdict(lambda: [[], []])
    counts = [{}, {}]
    for i in range(-2, args.rounds):
        if i == -2 and binary == "bench_morrow":
            continue
        for side in (i % 2, 1 - i % 2):
            directory = (args.before, args.after)[side]
            # One instrumented process for allocations, then an uninstrumented
            # warmup and timed processes. The engine suite has no allocator hook.
            exe = binary if i == -2 or binary == "bench_morrow" else binary + "-time"
            output = subprocess.check_output([directory / exe], text=True)
            (args.logs / f"{binary}.{side}.{i}").write_text(output)
            rows, evidence = parse(binary, output)
            if reference is None:
                reference = (list(rows), evidence)
            elif reference != (list(rows), evidence):
                raise ValueError(f"{binary} workload, output or resource mismatch at {side}.{i}")
            if binary != "bench_morrow":
                measured = any(row[1] for row in rows.values() if len(row) == 4)
                if measured != (i == -2):
                    raise ValueError(f"{exe}: wrong allocation instrumentation")
            if i == -2:
                counts[side] = rows
            if i >= 0:
                for name, row in rows.items():
                    samples[name][side].append(row[0])
    print(f"{binary} | before | after | paired reduction [Q1, Q3] | allocations | reallocations | allocated bytes")
    for name, runs in samples.items():
        a, b = map(statistics.median, runs)
        lo, mid, hi = reduction(*runs)
        extra = []
        label = ""
        for j in (1, 2, 3):
            values = [row[name][j] if len(row.get(name, [])) > j else "" for row in counts]
            extra.extend(values)
            if values[0] != "":
                label += f" | {values[0]} → {values[1]}"
        units = "KiB" if name.endswith("(KiB)") else "ns"
        report.writerow([binary, name, units, a, b, lo, mid, hi, *extra])
        print(f"{name} | {a} | {b} | {mid} [{lo}, {hi}]{label}", flush=True)


if __name__ == "__main__":
    main()
