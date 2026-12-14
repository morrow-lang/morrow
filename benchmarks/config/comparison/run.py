#!/usr/bin/env python3
"""Reproducible cold-command comparison benchmark: Morrow vs Nix, Pkl, Starlark-Go.

Generates deterministic scaling fleet-config workloads, checks every engine against
an independent Python oracle (including negative validation cases), runs interleaved
cold process trials pinned to one CPU core, and writes results.json.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import math
import os
import platform
import random
import statistics
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

COMP_DIR = Path(__file__).resolve().parent
REPO_ROOT = COMP_DIR.parents[2]
WORKLOADS_DIR = COMP_DIR / "workloads"
TARGET_COMP = REPO_ROOT / "target" / "config-comparison"
TOOLS_DIR = TARGET_COMP / "tools"
INPUTS_DIR = TARGET_COMP / "inputs"
NIX_HOME = TARGET_COMP / "nix-home"
TMP_DIR = REPO_ROOT / "target" / "comparison-tmp"

MORROW_BIN = REPO_ROOT / "target" / "release" / "morrow"
NIX_INST_BIN = TOOLS_DIR / "nix-instantiate"
NIX_BIN = TOOLS_DIR / "nix"
PKL_BIN = TOOLS_DIR / "pkl"
STARLARK_BIN = TOOLS_DIR / "starlark"
MEASURE_BIN = TOOLS_DIR / "measure_cmd"

# Explicit Morrow VM budgets high enough for N=1024 while keeping deterministic
# instruction/memory metering enabled.
MORROW_FUEL = "5000000"
MORROW_MEMORY = "33554432"


def clean_nix_env() -> dict[str, str]:
    return {
        "PATH": "/usr/bin:/bin",
        "HOME": str(NIX_HOME),
        "XDG_CACHE_HOME": str(NIX_HOME / "cache"),
        "XDG_CONFIG_HOME": str(NIX_HOME / "conf"),
        "XDG_STATE_HOME": str(NIX_HOME / "state"),
        "NIX_CONF_DIR": str(NIX_HOME / "conf"),
        "NIX_STATE_DIR": str(NIX_HOME / "state"),
        "NIX_LOG_DIR": str(NIX_HOME / "log"),
        "NIX_STORE_DIR": str(NIX_HOME / "store"),
        "TMPDIR": str(TMP_DIR),
    }


def clean_base_env() -> dict[str, str]:
    return {
        "PATH": "/usr/bin:/bin",
        "HOME": str(NIX_HOME),
        "TMPDIR": str(TMP_DIR),
    }


# ---------------------------------------------------------------------------
# Independent Python reference oracle
# ---------------------------------------------------------------------------


def oracle_fleet_plan(layers: list[dict[str, Any]]) -> dict[str, Any]:
    net: dict[str, Any] = {
        "region": "us-east-1",
        "domain": "local.example",
        "ingressPort": 8080,
        "extraPorts": [],
    }
    pol: dict[str, Any] = {
        "requireTls": False,
        "minReplicas": 1,
        "defaultMemoryMb": 256,
        "basePackages": ["ca-certificates"],
    }
    services: list[dict[str, Any]] = []
    overrides: list[dict[str, Any]] = []

    for layer in layers:
        cfg = layer.get("config", {})
        if "network" in cfg:
            net.update(cfg["network"])
        if "policy" in cfg:
            pol.update(cfg["policy"])
        if "services" in cfg:
            services = cfg["services"]
        if "overrides" in cfg:
            overrides = cfg["overrides"]

    ov_map: dict[str, dict[str, Any]] = {}
    for ov in overrides:
        name = ov["name"]
        assert name and name not in ov_map
        ov_map[name] = ov

    seen: set[str] = set()
    resolved: list[dict[str, Any]] = []
    firewall: list[int] = list(net["extraPorts"])

    enabled_count = 0
    disabled_count = 0
    public_count = 0
    edge_count = 0
    api_count = 0
    worker_count = 0
    total_replicas = 0
    total_memory_mb = 0

    for svc in services:
        name = svc["name"]
        assert name and name not in seen
        seen.add(name)

        tier = svc["tier"]
        assert tier in ("edge", "api", "worker")

        eff_enabled = svc.get("enabled", True)
        eff_public = svc.get("public", False)
        eff_port = svc.get("port", 8080)
        eff_replicas = svc.get("replicas", 1)
        eff_mem = svc.get("memoryMb")
        if eff_mem is None:
            eff_mem = pol["defaultMemoryMb"]

        ov = ov_map.get(name)
        if ov is not None:
            if ov.get("enabled") is not None:
                eff_enabled = ov["enabled"]
            if ov.get("public") is not None:
                eff_public = ov["public"]
            if ov.get("port") is not None:
                eff_port = ov["port"]
            if ov.get("replicas") is not None:
                eff_replicas = ov["replicas"]
            if ov.get("memoryMb") is not None:
                eff_mem = ov["memoryMb"]

        assert not (eff_public and not eff_enabled)
        if not eff_enabled:
            disabled_count += 1
            continue

        final_replicas = (
            pol["minReplicas"]
            if (tier != "worker" and eff_replicas < pol["minReplicas"])
            else eff_replicas
        )
        scheme = "https" if (pol["requireTls"] and eff_public) else "http"
        svc_total_mem = final_replicas * eff_mem

        enabled_count += 1
        total_replicas += final_replicas
        total_memory_mb += svc_total_mem
        if eff_public:
            public_count += 1
            firewall.append(eff_port)
        if tier == "edge":
            edge_count += 1
        elif tier == "api":
            api_count += 1
        else:
            worker_count += 1

        resolved.append(
            {
                "name": name,
                "tier": tier,
                "public": eff_public,
                "port": eff_port,
                "replicas": final_replicas,
                "memoryMb": eff_mem,
                "totalMemoryMb": svc_total_mem,
                "endpoint": f"{scheme}://{name}.{net['domain']}:{eff_port}",
            }
        )

    assert set(ov_map.keys()).issubset(seen)
    if public_count > 0:
        firewall.append(net["ingressPort"])

    pkgs = list(pol["basePackages"])
    if public_count > 0:
        pkgs.append("nginx")
    if worker_count > 0:
        pkgs.append("worker-runtime")
    if pol["requireTls"]:
        pkgs.append("tls-certs")

    resolved.sort(key=lambda s: s["name"])
    return {
        "region": net["region"],
        "domain": net["domain"],
        "firewallPorts": sorted(set(firewall)),
        "packages": sorted(set(pkgs)),
        "services": resolved,
        "summary": {
            "enabledCount": enabled_count,
            "disabledCount": disabled_count,
            "publicCount": public_count,
            "edgeCount": edge_count,
            "apiCount": api_count,
            "workerCount": worker_count,
            "totalReplicas": total_replicas,
            "totalMemoryMb": total_memory_mb,
        },
    }


# ---------------------------------------------------------------------------
# Deterministic workload input generation (JSON + Nix + Pkl + Starlark)
# ---------------------------------------------------------------------------


def generate_layers(n_services: int) -> tuple[dict[str, Any], dict[str, Any], dict[str, Any]]:
    rng = random.Random(20261214 + n_services)
    tiers = ["edge", "api", "worker"]
    mem_choices = [None, None, 128, 256, 512, 1024]

    services: list[dict[str, Any]] = []
    for i in range(n_services):
        tier = tiers[i % 3]
        enabled = (i % 9) != 0
        public = enabled and (tier == "edge" or (tier == "api" and i % 4 == 1))
        # Deliberate port reuse across buckets so firewall deduplication does work.
        port = 10000 + ((i * 37) % max(8, n_services // 2))
        replicas = 1 + (i % 4)
        mem = mem_choices[i % len(mem_choices)]
        svc: dict[str, Any] = {
            "name": f"svc-{i:04d}",
            "tier": tier,
            "enabled": enabled,
            "public": public,
            "port": port,
            "replicas": replicas,
        }
        if mem is not None:
            svc["memoryMb"] = mem
        services.append(svc)

    # Shuffle order so sorting by name performs real O(N log N) work.
    rng.shuffle(services)

    n_overrides = max(4, n_services // 4)
    chosen_indices = rng.sample(range(n_services), min(n_overrides, n_services))
    overrides: list[dict[str, Any]] = []
    for idx_pos, svc_idx in enumerate(chosen_indices):
        svc = services[svc_idx]
        ov: dict[str, Any] = {"name": svc["name"]}
        mode = idx_pos % 4
        if mode == 0:
            ov["port"] = 20000 + (idx_pos % max(4, n_overrides // 2))
            ov["replicas"] = 3
        elif mode == 1:
            ov["memoryMb"] = 512
        elif mode == 2:
            # Safely disable only non-public services, or make enabled services public.
            if svc["enabled"] and not svc["public"]:
                ov["public"] = True
            elif not svc["enabled"]:
                ov["enabled"] = True
                ov["replicas"] = 2
            else:
                ov["replicas"] = 4
        else:
            if not svc["public"]:
                ov["enabled"] = False
            else:
                ov["port"] = 24000 + (idx_pos % max(4, n_overrides // 2))
        overrides.append(ov)

    base = {
        "config": {
            "network": {
                "region": "eu-central-1",
                "domain": "internal.example",
                "ingressPort": 8080,
                "extraPorts": [22, 9100],
            },
            "policy": {
                "requireTls": False,
                "minReplicas": 1,
                "defaultMemoryMb": 256,
                "basePackages": ["ca-certificates", "curl"],
            },
            "services": services,
        }
    }
    prod = {
        "config": {
            "policy": {
                "requireTls": True,
                "minReplicas": 2,
                "defaultMemoryMb": 512,
                "basePackages": ["ca-certificates", "envoy", "otel-collector"],
            },
            "overrides": overrides,
        }
    }
    node = {
        "config": {
            "network": {
                "domain": "prod.example.com",
                "ingressPort": 443,
                "extraPorts": [22, 443, 9100, 22],
            }
        }
    }
    return base, prod, node


def to_nix(val: Any) -> str:
    if val is None:
        return "null"
    if isinstance(val, bool):
        return "true" if val else "false"
    if isinstance(val, int):
        return str(val)
    if isinstance(val, str):
        return json.dumps(val)
    if isinstance(val, list):
        return "[ " + " ".join(to_nix(x) for x in val) + " ]"
    if isinstance(val, dict):
        items = [f"{json.dumps(k)} = {to_nix(v)};" for k, v in val.items()]
        return "{ " + " ".join(items) + " }"
    raise TypeError(f"unsupported Nix value: {type(val)}")


def to_starlark(val: Any) -> str:
    if val is None:
        return "None"
    if isinstance(val, bool):
        return "True" if val else "False"
    if isinstance(val, int):
        return str(val)
    if isinstance(val, str):
        return json.dumps(val)
    if isinstance(val, list):
        return "[" + ", ".join(to_starlark(x) for x in val) + "]"
    if isinstance(val, dict):
        items = [f"{json.dumps(k)}: {to_starlark(v)}" for k, v in val.items()]
        return "{" + ", ".join(items) + "}"
    raise TypeError(f"unsupported Starlark value: {type(val)}")


def to_pkl_val(val: Any) -> str:
    if val is None:
        return "null"
    if isinstance(val, bool):
        return "true" if val else "false"
    if isinstance(val, int):
        return str(val)
    if isinstance(val, str):
        return json.dumps(val)
    if isinstance(val, list):
        return "List(" + ", ".join(to_pkl_val(x) for x in val) + ")"
    raise TypeError(f"unsupported Pkl value: {type(val)}")


def write_pkl_native_layers(
    out_dir: Path,
    base: dict[str, Any],
    prod: dict[str, Any],
    node: dict[str, Any],
) -> Path:
    fleet_native_pkl = WORKLOADS_DIR / "fleet_native.pkl"
    fleet_lib_pkl = WORKLOADS_DIR / "fleet_lib.pkl"
    rel_native = os.path.relpath(fleet_native_pkl, out_dir)
    rel_lib = os.path.relpath(fleet_lib_pkl, out_dir)

    def render_service(s: dict[str, Any]) -> str:
        fields = [
            f'name = {json.dumps(s["name"])}',
            f'tier = {json.dumps(s["tier"])}',
            f'enabled = {to_pkl_val(s["enabled"])}',
            f'public = {to_pkl_val(s["public"])}',
            f'port = {s["port"]}',
            f'replicas = {s["replicas"]}',
        ]
        if "memoryMb" in s:
            fields.append(f'memoryMb = {to_pkl_val(s["memoryMb"])}')
        return "new lib.ServiceSpec { " + "; ".join(fields) + " }"

    def render_override(ov: dict[str, Any]) -> str:
        fields = [f'name = {json.dumps(ov["name"])}']
        for k in ("enabled", "public", "port", "replicas", "memoryMb"):
            if k in ov:
                fields.append(f"{k} = {to_pkl_val(ov[k])}")
        return "new lib.ServiceOverride { " + "; ".join(fields) + " }"

    base_cfg = base["config"]
    base_net = base_cfg["network"]
    base_pol = base_cfg["policy"]
    svc_lines = ",\n      ".join(render_service(s) for s in base_cfg["services"])
    base_pkl = f'''amends "{rel_native}"
import "{rel_lib}" as lib

config {{
  network {{
    region = {json.dumps(base_net["region"])}
    domain = {json.dumps(base_net["domain"])}
    ingressPort = {base_net["ingressPort"]}
    extraPorts = {to_pkl_val(base_net["extraPorts"])}
  }}
  policy {{
    requireTls = {to_pkl_val(base_pol["requireTls"])}
    minReplicas = {base_pol["minReplicas"]}
    defaultMemoryMb = {base_pol["defaultMemoryMb"]}
    basePackages = {to_pkl_val(base_pol["basePackages"])}
  }}
  services = List(
      {svc_lines}
  )
}}
'''
    (out_dir / "base.pkl").write_text(base_pkl, encoding="utf-8")

    prod_cfg = prod["config"]
    prod_pol = prod_cfg["policy"]
    ov_lines = ",\n      ".join(render_override(ov) for ov in prod_cfg["overrides"])
    prod_pkl = f'''amends "base.pkl"
import "{rel_lib}" as lib

config {{
  policy {{
    requireTls = {to_pkl_val(prod_pol["requireTls"])}
    minReplicas = {prod_pol["minReplicas"]}
    defaultMemoryMb = {prod_pol["defaultMemoryMb"]}
    basePackages = {to_pkl_val(prod_pol["basePackages"])}
  }}
  overrides = List(
      {ov_lines}
  )
}}
'''
    (out_dir / "prod.pkl").write_text(prod_pkl, encoding="utf-8")

    node_net = node["config"]["network"]
    node_pkl = f'''amends "prod.pkl"

config {{
  network {{
    domain = {json.dumps(node_net["domain"])}
    ingressPort = {node_net["ingressPort"]}
    extraPorts = {to_pkl_val(node_net["extraPorts"])}
  }}
}}
'''
    node_path = out_dir / "node.pkl"
    node_path.write_text(node_pkl, encoding="utf-8")
    return node_path


def write_case_files(case_dir: Path, base: dict[str, Any], prod: dict[str, Any], node: dict[str, Any]) -> dict[str, Any]:
    json_dir = case_dir / "json"
    native_dir = case_dir / "native"
    json_dir.mkdir(parents=True, exist_ok=True)
    native_dir.mkdir(parents=True, exist_ok=True)

    base_json_str = json.dumps(base, separators=(",", ":"))
    prod_json_str = json.dumps(prod, separators=(",", ":"))
    node_json_str = json.dumps(node, separators=(",", ":"))

    base_json = json_dir / "base.json"
    prod_json = json_dir / "prod.json"
    node_json = json_dir / "node.json"
    base_json.write_text(base_json_str, encoding="utf-8")
    prod_json.write_text(prod_json_str, encoding="utf-8")
    node_json.write_text(node_json_str, encoding="utf-8")

    # Starlark JSON-layer files (cmd/starlark has no file-read builtin, so load() supplies the exact JSON strings).
    # Paths are relative to REPO_ROOT so every engine launches from REPO_ROOT without chdir.
    star_lib_rel = os.path.relpath(WORKLOADS_DIR / "fleet_lib.star", REPO_ROOT)
    layers_json_star = json_dir / "layers_json.star"
    layers_json_star.write_text(
        f"BASE_JSON = {json.dumps(base_json_str)}\n"
        f"PROD_JSON = {json.dumps(prod_json_str)}\n"
        f"NODE_JSON = {json.dumps(node_json_str)}\n",
        encoding="utf-8",
    )
    star_json_entry = json_dir / "eval_json.star"
    star_json_entry.write_text(
        f'load("{star_lib_rel}", "evaluate_json_layers")\n'
        f'load("{os.path.relpath(layers_json_star, REPO_ROOT)}", "BASE_JSON", "PROD_JSON", "NODE_JSON")\n'
        "print(json.encode(evaluate_json_layers(BASE_JSON, PROD_JSON, NODE_JSON)))\n",
        encoding="utf-8",
    )

    # Native Nix files
    base_nix = native_dir / "base.nix"
    prod_nix = native_dir / "prod.nix"
    node_nix = native_dir / "node.nix"
    base_nix.write_text(to_nix(base) + "\n", encoding="utf-8")
    prod_nix.write_text(to_nix(prod) + "\n", encoding="utf-8")
    node_nix.write_text(to_nix(node) + "\n", encoding="utf-8")

    # Native Starlark files
    layers_native_star = native_dir / "layers_native.star"
    layers_native_star.write_text(
        f"BASE = {to_starlark(base)}\n"
        f"PROD = {to_starlark(prod)}\n"
        f"NODE = {to_starlark(node)}\n",
        encoding="utf-8",
    )
    star_native_entry = native_dir / "eval_native.star"
    star_native_entry.write_text(
        f'load("{star_lib_rel}", "evaluate_layers")\n'
        f'load("{os.path.relpath(layers_native_star, REPO_ROOT)}", "BASE", "PROD", "NODE")\n'
        "print(json.encode(evaluate_layers([BASE, PROD, NODE])))\n",
        encoding="utf-8",
    )

    # Native Pkl amends modules
    pkl_native_entry = write_pkl_native_layers(native_dir, base, prod, node)

    return {
        "json_bytes": len(base_json_str) + len(prod_json_str) + len(node_json_str),
        "base_json": base_json,
        "prod_json": prod_json,
        "node_json": node_json,
        "star_json_entry": star_json_entry,
        "base_nix": base_nix,
        "prod_nix": prod_nix,
        "node_nix": node_nix,
        "star_native_entry": star_native_entry,
        "pkl_native_entry": pkl_native_entry,
    }


# ---------------------------------------------------------------------------
# Process execution and timing
# ---------------------------------------------------------------------------


def run_capture(cmd: list[str], cwd: Path, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)


def run_timed_once(cmd: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, float, int]:
    """Run one cold command via the tiny C vfork+exec probe and return (wall_ns, cpu_ms, maxrss_kib)."""
    res = subprocess.run(
        [str(MEASURE_BIN), *cmd],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        diag = run_capture(cmd, cwd, env)
        raise RuntimeError(
            f"command failed (exit {res.returncode}): {' '.join(cmd)}\n{diag.stderr}"
        )
    parts = res.stdout.strip().split()
    if len(parts) != 3:
        raise RuntimeError(f"unexpected measure_cmd output: {res.stdout!r}")
    return int(parts[0]), float(parts[1]), int(parts[2])


def nearest_rank(values: list[float], pct: float) -> float:
    ordered = sorted(values)
    idx = max(0, min(len(ordered) - 1, math.ceil((pct / 100.0) * len(ordered)) - 1))
    return ordered[idx]


def summarize(samples_ns: list[int], cpu_ms_list: list[float], rss_kib_list: list[int]) -> dict[str, float]:
    ms = [x / 1_000_000.0 for x in samples_ns]
    return {
        "p50_ms": round(nearest_rank(ms, 50), 3),
        "p95_ms": round(nearest_rank(ms, 95), 3),
        "min_ms": round(min(ms), 3),
        "mean_ms": round(statistics.mean(ms), 3),
        "cpu_p50_ms": round(nearest_rank(cpu_ms_list, 50), 3),
        "maxrss_kib_p50": int(nearest_rank([float(x) for x in rss_kib_list], 50)),
        "trials": len(ms),
    }


def benchmark_interleaved(
    specs: list[tuple[str, list[str], Path, dict[str, str]]],
    warmups: int,
    trials: int,
) -> dict[str, dict[str, float]]:
    wall: dict[str, list[int]] = {name: [] for name, _, _, _ in specs}
    cpu: dict[str, list[float]] = {name: [] for name, _, _, _ in specs}
    rss: dict[str, list[int]] = {name: [] for name, _, _, _ in specs}

    total = warmups + trials
    for i in range(total):
        order = specs if (i % 2 == 0) else list(reversed(specs))
        for name, cmd, cwd, env in order:
            w_ns, c_ms, r_kib = run_timed_once(cmd, cwd, env)
            if i >= warmups:
                wall[name].append(w_ns)
                cpu[name].append(c_ms)
                rss[name].append(r_kib)

    return {name: summarize(wall[name], cpu[name], rss[name]) for name, _, _, _ in specs}


# ---------------------------------------------------------------------------
# Command builders
# ---------------------------------------------------------------------------


def build_startup_specs() -> list[tuple[str, list[str], Path, dict[str, str]]]:
    base_env = clean_base_env()
    nix_env = clean_nix_env()
    return [
        (
            "morrow",
            [str(MORROW_BIN), "config", "eval", "--strict", str(WORKLOADS_DIR / "startup.mr")],
            REPO_ROOT,
            base_env,
        ),
        (
            "starlark",
            [str(STARLARK_BIN), str(WORKLOADS_DIR / "startup.star")],
            REPO_ROOT,
            base_env,
        ),
        (
            "nix_instantiate",
            [
                str(NIX_INST_BIN),
                "--store",
                "dummy://",
                "--eval",
                "--strict",
                "--json",
                str(WORKLOADS_DIR / "startup.nix"),
            ],
            REPO_ROOT,
            nix_env,
        ),
        (
            "nix_eval",
            [
                str(NIX_BIN),
                "--extra-experimental-features",
                "nix-command",
                "eval",
                "--store",
                "dummy://",
                "--json",
                "--file",
                str(WORKLOADS_DIR / "startup.nix"),
            ],
            REPO_ROOT,
            nix_env,
        ),
        (
            "pkl",
            [str(PKL_BIN), "eval", "-f", "json", str(WORKLOADS_DIR / "startup.pkl")],
            REPO_ROOT,
            base_env,
        ),
    ]


def build_json_specs(files: dict[str, Any]) -> list[tuple[str, list[str], Path, dict[str, str]]]:
    base_env = clean_base_env()
    nix_env = clean_nix_env()
    return [
        (
            "morrow",
            [
                str(MORROW_BIN),
                "config",
                "eval",
                "--strict",
                "--fuel",
                MORROW_FUEL,
                "--memory",
                MORROW_MEMORY,
                "--layer",
                str(files["base_json"]),
                "--layer",
                str(files["prod_json"]),
                "--layer",
                str(files["node_json"]),
                str(WORKLOADS_DIR / "fleet.mr"),
            ],
            REPO_ROOT,
            base_env,
        ),
        (
            "starlark",
            [str(STARLARK_BIN), str(files["star_json_entry"])],
            REPO_ROOT,
            base_env,
        ),
        (
            "nix_instantiate",
            [
                str(NIX_INST_BIN),
                "--store",
                "dummy://",
                "--eval",
                "--strict",
                "--json",
                "--argstr",
                "base",
                str(files["base_json"]),
                "--argstr",
                "prod",
                str(files["prod_json"]),
                "--argstr",
                "node",
                str(files["node_json"]),
                str(WORKLOADS_DIR / "fleet_json.nix"),
            ],
            REPO_ROOT,
            nix_env,
        ),
        (
            "pkl",
            [
                str(PKL_BIN),
                "eval",
                "-f",
                "json",
                "-p",
                f"base={files['base_json']}",
                "-p",
                f"prod={files['prod_json']}",
                "-p",
                f"node={files['node_json']}",
                str(WORKLOADS_DIR / "fleet_json.pkl"),
            ],
            REPO_ROOT,
            base_env,
        ),
    ]


def build_native_specs(files: dict[str, Any]) -> list[tuple[str, list[str], Path, dict[str, str]]]:
    base_env = clean_base_env()
    nix_env = clean_nix_env()
    return [
        (
            "morrow",
            [
                str(MORROW_BIN),
                "config",
                "eval",
                "--strict",
                "--fuel",
                MORROW_FUEL,
                "--memory",
                MORROW_MEMORY,
                "--layer",
                str(files["base_json"]),
                "--layer",
                str(files["prod_json"]),
                "--layer",
                str(files["node_json"]),
                str(WORKLOADS_DIR / "fleet.mr"),
            ],
            REPO_ROOT,
            base_env,
        ),
        (
            "starlark",
            [str(STARLARK_BIN), str(files["star_native_entry"])],
            REPO_ROOT,
            base_env,
        ),
        (
            "nix_instantiate",
            [
                str(NIX_INST_BIN),
                "--store",
                "dummy://",
                "--eval",
                "--strict",
                "--json",
                "--arg",
                "base",
                f"import {files['base_nix']}",
                "--arg",
                "prod",
                f"import {files['prod_nix']}",
                "--arg",
                "node",
                f"import {files['node_nix']}",
                str(WORKLOADS_DIR / "fleet_native.nix"),
            ],
            REPO_ROOT,
            nix_env,
        ),
        (
            "pkl",
            [str(PKL_BIN), "eval", "-f", "json", str(files["pkl_native_entry"])],
            REPO_ROOT,
            base_env,
        ),
    ]


# ---------------------------------------------------------------------------
# Verification (positive oracle + negative validation tests)
# ---------------------------------------------------------------------------


def verify_specs(
    label: str,
    specs: list[tuple[str, list[str], Path, dict[str, str]]],
    expected: dict[str, Any],
) -> None:
    for name, cmd, cwd, env in specs:
        res = run_capture(cmd, cwd, env)
        if res.returncode != 0:
            raise RuntimeError(
                f"[{label}] {name} failed (exit {res.returncode}):\n"
                f"cmd: {' '.join(cmd)}\nstdout:\n{res.stdout}\nstderr:\n{res.stderr}"
            )
        # go.starlark.net/cmd/starlark routes Starlark print() to stderr by default.
        payload = res.stderr if name == "starlark" else res.stdout
        try:
            got = json.loads(payload)
        except json.JSONDecodeError as exc:
            raise RuntimeError(f"[{label}] {name} emitted invalid JSON: {exc}\n{payload[:400]}") from exc
        if got != expected:
            raise RuntimeError(
                f"[{label}] {name} output disagrees with Python oracle!\n"
                f"expected keys: {sorted(expected.keys())}, got keys: {sorted(got.keys())}\n"
                f"expected summary: {expected.get('summary')}\ngot summary: {got.get('summary')}"
            )


def verify_negative_cases() -> list[str]:
    base, prod, node = generate_layers(8)

    cases: list[tuple[str, dict[str, Any], dict[str, Any], dict[str, Any]]] = []

    # 1. Out-of-range port
    b1, p1, n1 = json.loads(json.dumps(base)), json.loads(json.dumps(prod)), json.loads(json.dumps(node))
    n1["config"]["network"]["ingressPort"] = 70000
    cases.append(("bad_port", b1, p1, n1))

    # 2. Public service with enabled=false
    b2, p2, n2 = json.loads(json.dumps(base)), json.loads(json.dumps(prod)), json.loads(json.dumps(node))
    b2["config"]["services"][0]["enabled"] = False
    b2["config"]["services"][0]["public"] = True
    cases.append(("public_disabled", b2, p2, n2))

    # 3. Duplicate service name
    b3, p3, n3 = json.loads(json.dumps(base)), json.loads(json.dumps(prod)), json.loads(json.dumps(node))
    dup = dict(b3["config"]["services"][0])
    b3["config"]["services"].append(dup)
    cases.append(("duplicate_service", b3, p3, n3))

    # 4. Override targeting unknown service
    b4, p4, n4 = json.loads(json.dumps(base)), json.loads(json.dumps(prod)), json.loads(json.dumps(node))
    p4["config"]["overrides"].append({"name": "svc-nonexistent", "replicas": 2})
    cases.append(("unknown_override", b4, p4, n4))

    # 5. Unknown key typo in layer
    b5, p5, n5 = json.loads(json.dumps(base)), json.loads(json.dumps(prod)), json.loads(json.dumps(node))
    n5["config"]["network"]["ingresPort"] = 443
    cases.append(("unknown_key", b5, p5, n5))

    verified: list[str] = []
    for case_name, cb, cp, cn in cases:
        case_dir = INPUTS_DIR / "negative" / case_name
        files = write_case_files(case_dir, cb, cp, cn)
        for eng, cmd, cwd, env in build_json_specs(files):
            res = run_capture(cmd, cwd, env)
            if res.returncode == 0:
                raise RuntimeError(
                    f"[negative:{case_name}] {eng} unexpectedly succeeded!\nstdout: {res.stdout[:200]}"
                )
        verified.append(case_name)
    return verified


def gather_environment_info(pinned_cpu: int | None) -> dict[str, Any]:
    cpu_model = "unknown"
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass

    governor = "unknown"
    try:
        governor = Path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor").read_text(encoding="utf-8").strip()
    except OSError:
        pass

    git_rev = subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"], cwd=REPO_ROOT, capture_output=True, text=True, check=True
    ).stdout.strip()

    def ver(cmd: list[str], env: dict[str, str] | None = None) -> str:
        r = subprocess.run(cmd, env=env, capture_output=True, text=True, check=True)
        return r.stdout.strip().splitlines()[0]

    nix_real = NIX_BIN.resolve()
    nix_store_dir = TOOLS_DIR / "nix-relocated"
    nix_closure_bytes = sum(
        p.stat().st_size for p in nix_store_dir.rglob("*") if p.is_file() and not p.is_symlink()
    )

    return {
        "timestamp_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "git_rev": git_rev,
        "os": platform.platform(),
        "kernel": platform.release(),
        "arch": platform.machine(),
        "cpu_model": cpu_model,
        "governor": governor,
        "pinned_cpu": pinned_cpu,
        "tools": {
            "morrow": {
                "version": ver([str(MORROW_BIN), "--version"]),
                "binary_bytes": MORROW_BIN.stat().st_size,
                "binary_sha256": hashlib.sha256(MORROW_BIN.read_bytes()).hexdigest(),
                "fuel_limit": int(MORROW_FUEL),
                "memory_limit_bytes": int(MORROW_MEMORY),
            },
            "nix": {
                "version": ver([str(NIX_BIN), "--version"], env=clean_nix_env()),
                "binary_bytes": nix_real.stat().st_size,
                "closure_bytes": nix_closure_bytes,
                "store_mode": "dummy:// (relocated tarball in target/, zero host /nix mutation)",
            },
            "pkl": {
                "version": ver([str(PKL_BIN), "--version"]),
                "binary_bytes": PKL_BIN.stat().st_size,
            },
            "starlark": {
                "version": "go.starlark.net/cmd/starlark@v0.0.0-20261204002516-d911e04ae551",
                "binary_bytes": STARLARK_BIN.stat().st_size,
            },
        },
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Run cold-command config comparison benchmarks.")
    parser.add_argument("--scales", default="16,128,512,1024", help="Comma-separated service counts.")
    parser.add_argument("--warmups", type=int, default=3, help="Untimed warmup runs per case.")
    parser.add_argument("--trials", type=int, default=21, help="Timed trials per case.")
    parser.add_argument("--startup-trials", type=int, default=31, help="Timed trials for startup probe.")
    parser.add_argument("--cpu", default=os.environ.get("BENCH_CPU", "2"), help="CPU core to pin to, or 'none'.")
    parser.add_argument("--verify-only", action="store_true", help="Only generate and verify outputs.")
    parser.add_argument("--out", default=str(COMP_DIR / "results.json"), help="Output JSON path.")
    args = parser.parse_args()

    TMP_DIR.mkdir(parents=True, exist_ok=True)
    INPUTS_DIR.mkdir(parents=True, exist_ok=True)
    for sub in ("conf", "state", "cache", "log", "store"):
        (NIX_HOME / sub).mkdir(parents=True, exist_ok=True)

    for required in (MORROW_BIN, NIX_INST_BIN, NIX_BIN, PKL_BIN, STARLARK_BIN, MEASURE_BIN):
        if not required.exists():
            raise SystemExit(f"missing tool {required}; run benchmarks/config/comparison/setup_tools.sh first")

    pinned_cpu: int | None = None
    if args.cpu != "none":
        pinned_cpu = int(args.cpu)
        os.sched_setaffinity(0, {pinned_cpu})
        print(f"Pinned runner and child processes to CPU {pinned_cpu}")

    scales = [int(x.strip()) for x in args.scales.split(",") if x.strip()]

    # 1. Verify startup
    startup_specs = build_startup_specs()
    verify_specs("startup", startup_specs, {"ok": True})
    print("Verified startup trivial config across all engines.")

    # 2. Generate and verify all scales (both shared-JSON and native-layer modes)
    scale_files: dict[int, dict[str, Any]] = {}
    for n in scales:
        base, prod, node = generate_layers(n)
        expected = oracle_fleet_plan([base, prod, node])
        files = write_case_files(INPUTS_DIR / f"n{n}", base, prod, node)
        scale_files[n] = files
        verify_specs(f"json_n{n}", build_json_specs(files), expected)
        verify_specs(f"native_n{n}", build_native_specs(files), expected)
        print(
            f"Verified N={n:4d} (JSON layers {files['json_bytes']:6d} B, "
            f"enabled={expected['summary']['enabledCount']}, "
            f"firewall={len(expected['firewallPorts'])}) across all engines (JSON + native)."
        )

    # Also verify and prepare N=0 empty fleet case to isolate fleet program parse/compile cost.
    empty_base = {
        "config": {
            "network": {
                "region": "eu-central-1",
                "domain": "internal.example",
                "ingressPort": 8080,
                "extraPorts": [22, 9100],
            },
            "policy": {
                "requireTls": False,
                "minReplicas": 1,
                "defaultMemoryMb": 256,
                "basePackages": ["ca-certificates", "curl"],
            },
            "services": [],
        }
    }
    empty_prod = {
        "config": {
            "policy": {
                "requireTls": True,
                "minReplicas": 2,
                "defaultMemoryMb": 512,
                "basePackages": ["ca-certificates", "envoy", "otel-collector"],
            },
            "overrides": [],
        }
    }
    empty_node = {
        "config": {
            "network": {
                "domain": "prod.example.com",
                "ingressPort": 443,
                "extraPorts": [22, 443, 9100, 22],
            }
        }
    }
    n0_files = write_case_files(INPUTS_DIR / "n0", empty_base, empty_prod, empty_node)
    n0_expected = oracle_fleet_plan([empty_base, empty_prod, empty_node])
    verify_specs("json_n0", build_json_specs(n0_files), n0_expected)
    print("Verified N=   0 empty-fleet compile/load probe across all engines.")

    # 3. Verify negative validation cases
    neg_verified = verify_negative_cases()
    print(f"Verified negative validation cases ({', '.join(neg_verified)}) fail on all engines.")

    if args.verify_only:
        return

    # 4. Run benchmarks
    results: dict[str, Any] = {
        "environment": gather_environment_info(pinned_cpu),
        "protocol": {
            "warmups": args.warmups,
            "trials": args.trials,
            "startup_trials": args.startup_trials,
            "interleaved_order": True,
            "timing_probe": "measure_cmd (C vfork+exec+wait4 CLOCK_MONOTONIC)",
            "negative_cases_verified": neg_verified,
        },
        "startup": {},
        "fleet_n0_json": {},
        "fleet_json": {},
        "fleet_native": {},
        "nix_eval_comparison": {},
    }

    print(f"\nBenchmarking startup ({args.startup_trials} trials, {args.warmups} warmups)...")
    results["startup"] = benchmark_interleaved(startup_specs, args.warmups, args.startup_trials)
    for eng, st in results["startup"].items():
        print(f"  startup {eng:16s}: p50={st['p50_ms']:7.3f} ms  p95={st['p95_ms']:7.3f} ms  rss={st['maxrss_kib_p50']/1024:5.1f} MiB")

    print(f"\nBenchmarking fleet_n0_json ({args.trials} trials, {args.warmups} warmups)...")
    results["fleet_n0_json"] = benchmark_interleaved(build_json_specs(n0_files), args.warmups, args.trials)
    for eng, st in results["fleet_n0_json"].items():
        print(f"  n0_json {eng:16s}: p50={st['p50_ms']:7.3f} ms  p95={st['p95_ms']:7.3f} ms  rss={st['maxrss_kib_p50']/1024:5.1f} MiB")

    for n in scales:
        files = scale_files[n]
        print(f"\nBenchmarking fleet_json N={n} ({args.trials} trials, {args.warmups} warmups)...")
        json_res = benchmark_interleaved(build_json_specs(files), args.warmups, args.trials)
        results["fleet_json"][str(n)] = {"json_bytes": files["json_bytes"], "engines": json_res}
        for eng, st in json_res.items():
            print(f"  json   N={n:4d} {eng:16s}: p50={st['p50_ms']:7.3f} ms  p95={st['p95_ms']:7.3f} ms  rss={st['maxrss_kib_p50']/1024:5.1f} MiB")

        print(f"Benchmarking fleet_native N={n} ({args.trials} trials, {args.warmups} warmups)...")
        native_res = benchmark_interleaved(build_native_specs(files), args.warmups, args.trials)
        results["fleet_native"][str(n)] = {"engines": native_res}
        for eng, st in native_res.items():
            print(f"  native N={n:4d} {eng:16s}: p50={st['p50_ms']:7.3f} ms  p95={st['p95_ms']:7.3f} ms  rss={st['maxrss_kib_p50']/1024:5.1f} MiB")

    # Also compare `nix eval` vs `nix-instantiate` on N=512 JSON so readers see both Nix CLIs.
    if 512 in scale_files:
        f512 = scale_files[512]
        nix_env = clean_nix_env()
        nix_pair = [
            (
                "nix_instantiate",
                [
                    str(NIX_INST_BIN),
                    "--store",
                    "dummy://",
                    "--eval",
                    "--strict",
                    "--json",
                    "--argstr",
                    "base",
                    str(f512["base_json"]),
                    "--argstr",
                    "prod",
                    str(f512["prod_json"]),
                    "--argstr",
                    "node",
                    str(f512["node_json"]),
                    str(WORKLOADS_DIR / "fleet_json.nix"),
                ],
                REPO_ROOT,
                nix_env,
            ),
            (
                "nix_eval",
                [
                    str(NIX_BIN),
                    "--extra-experimental-features",
                    "nix-command",
                    "eval",
                    "--impure",
                    "--store",
                    "dummy://",
                    "--json",
                    "--expr",
                    (
                        f'import {WORKLOADS_DIR / "fleet_json.nix"} {{ '
                        f'base = {json.dumps(str(f512["base_json"]))}; '
                        f'prod = {json.dumps(str(f512["prod_json"]))}; '
                        f'node = {json.dumps(str(f512["node_json"]))}; }}'
                    ),
                ],
                REPO_ROOT,
                nix_env,
            ),
        ]
        verify_specs("nix_eval_n512", nix_pair, oracle_fleet_plan(list(generate_layers(512))))
        results["nix_eval_comparison"]["json_n512"] = benchmark_interleaved(nix_pair, args.warmups, args.trials)
        for eng, st in results["nix_eval_comparison"]["json_n512"].items():
            print(f"  nix512 {eng:16s}: p50={st['p50_ms']:7.3f} ms  p95={st['p95_ms']:7.3f} ms  rss={st['maxrss_kib_p50']/1024:5.1f} MiB")

    # Confirm Nix isolation left no store mutation.
    store_entries = list((NIX_HOME / "store").iterdir())
    if store_entries:
        raise RuntimeError(f"unexpected files written to isolated Nix store: {store_entries}")
    if Path("/nix").exists():
        print("note: /nix exists on host (untouched by benchmark)")

    out_path = Path(args.out)
    out_path.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    print(f"\nWrote {out_path}")


if __name__ == "__main__":
    main()
