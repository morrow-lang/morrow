#!/usr/bin/env bash
# Compile one isolated host against the checkout or a local git revision.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
work=$(mktemp -d "$PWD/target/config.XXXXXX")
trap 'rm -rf "$work"' EXIT
root="$PWD"
features=()
strict=""
if [[ ${1:-current} != current ]]; then
    root="$work/base"
    mkdir "$root"
    git archive "$1" | tar -xf - -C "$root"
fi
if [[ ${1:-current} == current || ${2:-} == strict ]]; then
    features+=(--features strict)
    strict='"morrow/strict-config"'
fi
mkdir "$work/host"
cp benchmarks/config/{main,wide,rss}.rs benchmarks/config/comparison/workloads/fleet.mr "$work/host/"
sed -i "s|RECIPES_PATH|$PWD/crates/morrow/examples/recipes.rs|" "$work/host/main.rs"
cat > "$work/host/Cargo.toml" <<TOML
[workspace]
[package]
name = "config-host"
version = "0.0.0"
edition = "2024"
publish = false
[[bin]]
name = "config-host"
path = "main.rs"
[[bin]]
name = "wide"
path = "wide.rs"
[features]
count = []
strict = [$strict]
[dependencies]
stats_alloc = "=0.1.10"
morrow = { package = "morrow-lang", path = "$root/crates/morrow" }
TOML
if [[ -n ${CONFIG_BENCH_OUT:-} ]]; then
    mkdir -p "$CONFIG_BENCH_OUT"
    cargo build --manifest-path "$work/host/Cargo.toml" --release "${features[@]}"
    for bin in config-host wide; do
        cp "$work/host/target/release/$bin" "$CONFIG_BENCH_OUT/$bin-time"
    done
fi
cargo build --features count --manifest-path "$work/host/Cargo.toml" --release "${features[@]}"
for bin in config-host wide; do
    if [[ -n ${CONFIG_BENCH_OUT:-} ]]; then
        mkdir -p "$CONFIG_BENCH_OUT"
        cp "$work/host/target/release/$bin" "$CONFIG_BENCH_OUT/$bin"
    fi
    "$work/host/target/release/$bin"
done
