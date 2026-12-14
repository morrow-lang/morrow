"""Interleave already-built binaries. Report median launch-to-exit time."""
import statistics
import subprocess
import sys
import time

binaries = sys.argv[1:] or ["target/release/morrow"]
for case in [["--version"], ["config", "eval", "conformance/run/typed_patch.mr"]]:
    samples = {exe: [] for exe in binaries}
    for i in range(55):
        for exe in (binaries if i % 2 else reversed(binaries)):
            start = time.perf_counter_ns()
            subprocess.run([exe, *case], check=True, stdout=subprocess.DEVNULL)
            if i >= 4:
                samples[exe].append(time.perf_counter_ns() - start)
    for exe, times in samples.items():
        print(exe, *case, statistics.median(times) / 1000, "us")
