#!/usr/bin/env bash
# Build the same out-of-tree Rust host against the pinned release or this checkout.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
features=()
case ${1:-current} in
  baseline)
    mkdir "$work/v1.2"
    git archive f3e7040914aa675184c2c66fc09f220e24f05fc8 | tar -xf - -C "$work/v1.2"
    dep="path = \"$work/v1.2/crates/morrow\"" ;;
  current) dep="path = \"$PWD/crates/morrow\""; features+=(--features session) ;;
  published) dep='version = "=1.3.0"'; features+=(--features session) ;;
  *) echo "usage: $0 [baseline|current|published]" >&2; exit 1 ;;
esac
mkdir "$work/host"
for module in zeile_start editor buffers; do
  git -C "${ZEILE_REPO:?Set ZEILE_REPO to the Zeile checkout}" show \
    "3624604d14aad63b0e7602430a49ee13451393df:plugins/$module.mr" > "$work/host/$module.mr"
done
cp benchmarks/session.rs "$work/host/main.rs"
cat > "$work/host/Cargo.toml" <<TOML
[package]
name = "session-host"
version = "0.0.0"
edition = "2024"
publish = false
[workspace]
[[bin]]
name = "session-host"
path = "main.rs"
[features]
session = []
[dependencies]
stats_alloc = "=0.1.10"
morrow = { package = "morrow-lang", $dep, default-features = false, features = ["compiler", "std-core", "std-json", "analysis", "debug", "snapshot", "symbolic"] }
TOML
cargo run --manifest-path "$work/host/Cargo.toml" --release "${features[@]}"
