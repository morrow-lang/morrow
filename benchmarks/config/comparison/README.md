# Planning a fleet from three layers

This measures the full cost of a new process reading configuration and printing a validated plan. Starlark-Go had the lowest median at 16 and 128 services. Morrow had the lowest median at 512 and 1,024. The [in-process measurements](../README.md) cover repeated evaluation separately.

## Run it

On x86-64 Linux, install Rust, Go, Python 3, a C compiler, curl, tar with xz support and patchelf. From the repository root run

```sh
benchmarks/config/comparison/run.sh --verify-only
benchmarks/config/comparison/run.sh --warmups 4 --trials 25 --startup-trials 35
```

The [setup script](setup_tools.sh) builds the release CLI and a pinned Starlark-Go interpreter. It downloads checksum-verified Pkl and Nix binaries under `target/config-comparison`. It relocates Nix there and runs it against `dummy://` with private state directories. The runner checks that the scratch store stays empty. No build, package installation or evaluation against the system store is part of the workload.

The [runner](run.py) pins each child to CPU 2. Choose a permitted core with `--cpu` or use `--cpu none`. Pass `--scales 16,128,512,1024` to select sizes. The default destination is `target/config-comparison/results.json`. The [reference data](results.json) includes the command versions, binary sizes, Morrow executable hash, p95, CPU time and peak resident memory.

## Measured commands

Each implementation reads base, production and machine layers. It applies defaults and overrides, checks names, port ranges, memory, replicas and exposure, and derives endpoints, sorted firewall ports, packages and summary counts. Before timing, an independent Python implementation checks the complete decoded JSON output. All four commands rejected five invalid inputs. They covered an invalid port, a disabled public service, a duplicate service, an unknown override target and an unknown field.

The [Morrow program](workloads/fleet.mr) uses `List<Port>`, `Option<MemoryMb>` and strict layers. Other implementations use [Starlark dictionaries](workloads/fleet_lib.star), [Nix attribute sets](workloads/fleet_lib.nix) and [Pkl classes](workloads/fleet_lib.pkl). Starlark-Go loads the same JSON text from a generated module because the CLI lacks a file reader. Pkl emits formatted JSON. The primary Nix command uses `nix-instantiate --eval --strict --json`. A separate sample uses `nix eval`. Neither invokes NixOS or evaluates nixpkgs.

Only Morrow enforces deterministic fuel and logical memory limits. The benchmark gives it 5,000,000 fuel and 32 MiB to accommodate the larger inputs. These measurements cover the same outputs and the five specified rejection cases. The engines differ in static checks, isolation, input syntax and diagnostic behavior.

## Reference run

These are median milliseconds per process at revision `81edc67` on a Ryzen 7 PRO 7840U. Each case had four warmups and 25 interleaved trials, or 35 for startup. A small C launcher times execution through exit and reads peak RSS with `wait4`. File caches stay warm. Startup emits a one-field object. The zero-service case still loads the whole planner.

| Services, JSON input | Morrow | Starlark-Go | Nix 2.36.1 | Pkl 0.33.1 |
| --- | ---: | ---: | ---: | ---: |
| Startup | 1.39 | 2.22 | 26.52 | 6.81 |
| 0 | 3.91 | 2.92 | 25.43 | 10.85 |
| 16 | 4.05 | 3.22 | 26.41 | 17.54 |
| 128 | 5.02 | 4.79 | 27.44 | 24.29 |
| 512 | 8.11 | 10.05 | 29.52 | 47.42 |
| 1024 | 12.08 | 21.75 | 37.86 | 82.10 |

For 1,024 services, the layers contain 112,895 bytes. The plan has 876 enabled services and 317 unique firewall ports. Median peak RSS was 9.7 MiB for Morrow, 13.0 MiB for Starlark-Go, 59.4 MiB for Nix and 101.6 MiB for Pkl.

A second run loads language-specific layer files, including Pkl `amends` modules. Morrow uses the same JSON files as above. The difference between its two rows gives a sense of timing variation.

| Services, native input | Morrow | Starlark-Go | Nix 2.36.1 | Pkl 0.33.1 |
| --- | ---: | ---: | ---: | ---: |
| 16 | 4.08 | 3.33 | 25.82 | 11.45 |
| 128 | 4.98 | 5.40 | 26.04 | 17.26 |
| 512 | 7.98 | 13.60 | 32.25 | 43.33 |
| 1024 | 11.81 | 25.79 | 38.89 | 71.71 |
