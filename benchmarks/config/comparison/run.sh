#!/usr/bin/env bash
# Setup pinned external tools in target/ and run the cold-command comparison suite.
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$DIR/../../.." && pwd)"
export TMPDIR="${TMPDIR:-$REPO_ROOT/target/comparison-tmp}"
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
mkdir -p "$TMPDIR"

"$DIR/setup_tools.sh"
exec python3 "$DIR/run.py" "$@"
