#!/usr/bin/env bash
# Download, verify, and unpack pinned comparison tools strictly inside target/.
# Never modifies the host system, credentials, or any real /nix store.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
export TMPDIR="${TMPDIR:-$REPO_ROOT/target/comparison-tmp}"
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0

COMP_DIR="$REPO_ROOT/target/config-comparison"
DL_DIR="$COMP_DIR/downloads"
TOOLS_DIR="$COMP_DIR/tools"
NIX_HOME="$COMP_DIR/nix-home"

mkdir -p "$TMPDIR" "$DL_DIR" "$TOOLS_DIR" "$NIX_HOME"/{conf,state,cache,log,store}

# Pinned upstream versions and SHA-256 digests (Linux x86_64)
PKL_VERSION="0.33.1"
PKL_URL="https://github.com/apple/pkl/releases/download/${PKL_VERSION}/pkl-linux-amd64"
PKL_SHA256="acbca9bb4f31139d09e295d03c9fb25f77edf5a74af4e772b56b32dc6dc17c44"

NIX_VERSION="2.36.1"
NIX_URL="https://releases.nixos.org/nix/nix-${NIX_VERSION}/nix-${NIX_VERSION}-x86_64-linux.tar.xz"
NIX_SHA256="f2e2db957cdd61d1553e1080e984044413cf46c714ce06ba2e2cc9b84297e678"

STARLARK_PKG="go.starlark.net/cmd/starlark"
STARLARK_VERSION="v0.0.0-20261204002516-d911e04ae551"

ARCH="$(uname -m)"
OS="$(uname -s)"
if [[ "$OS" != "Linux" || "$ARCH" != "x86_64" ]]; then
    echo "error: pinned binaries in setup_tools.sh target Linux x86_64 (found ${OS} ${ARCH})" >&2
    exit 1
fi

# 1. Morrow release CLI
MORROW_BIN="$REPO_ROOT/target/release/morrow"
cargo build --release --locked -p morrow-lang-cli --manifest-path "$REPO_ROOT/Cargo.toml"

# 2. Pkl native Linux x86_64 binary
PKL_BIN="$TOOLS_DIR/pkl"
if [[ ! -x "$PKL_BIN" ]] || ! echo "${PKL_SHA256}  ${PKL_BIN}" | sha256sum -c --status -; then
    echo "Downloading Pkl ${PKL_VERSION}..."
    curl -fsSL -o "$PKL_BIN.tmp" "$PKL_URL"
    echo "${PKL_SHA256}  ${PKL_BIN}.tmp" | sha256sum -c -
    chmod +x "$PKL_BIN.tmp"
    mv "$PKL_BIN.tmp" "$PKL_BIN"
fi

# 3. Nix standalone extraction + local ELF relocation inside target/
NIX_TAR="$DL_DIR/nix-${NIX_VERSION}-x86_64-linux.tar.xz"
if [[ ! -f "$NIX_TAR" ]] || ! echo "${NIX_SHA256}  ${NIX_TAR}" | sha256sum -c --status -; then
    echo "Downloading Nix ${NIX_VERSION}..."
    curl -fsSL -o "$NIX_TAR.tmp" "$NIX_URL"
    echo "${NIX_SHA256}  ${NIX_TAR}.tmp" | sha256sum -c -
    mv "$NIX_TAR.tmp" "$NIX_TAR"
fi

NIX_EXTRACTED="$TOOLS_DIR/nix-extracted"
NIX_RELOCATED="$TOOLS_DIR/nix-relocated"
NIX_MARKER="$NIX_RELOCATED/.relocated-${NIX_VERSION}"

if [[ ! -f "$NIX_MARKER" ]]; then
    if ! command -v patchelf >/dev/null 2>&1; then
        echo "error: patchelf is required to relocate standalone Nix inside target/" >&2
        exit 1
    fi
    echo "Extracting and relocating Nix ${NIX_VERSION} into target/..."
    rm -rf "$NIX_EXTRACTED" "$NIX_RELOCATED"
    mkdir -p "$NIX_EXTRACTED"
    tar -xf "$NIX_TAR" -C "$NIX_EXTRACTED" --strip-components=1
    cp -a "$NIX_EXTRACTED/store" "$NIX_RELOCATED"
    chmod -R u+w "$NIX_RELOCATED"

    python3 - "$NIX_RELOCATED" "$NIX_VERSION" <<'PY'
import glob, os, subprocess, sys

store_dir, nix_ver = sys.argv[1:3]

interp_matches = glob.glob(os.path.join(store_dir, "*-glibc-*/lib/ld-linux-x86-64.so.2"))
if not interp_matches:
    raise SystemExit("could not locate ld-linux-x86-64.so.2 in extracted Nix tarball")
interp = interp_matches[0]

nix_matches = glob.glob(os.path.join(store_dir, f"*-nix-{nix_ver}/bin/nix"))
if not nix_matches:
    raise SystemExit(f"could not locate nix-{nix_ver}/bin/nix in extracted Nix tarball")
nix_bin = nix_matches[0]

# Rewrite absolute /nix/store symlinks inside the relocated tree
for root, dirs, files in os.walk(store_dir):
    for name in dirs + files:
        p = os.path.join(root, name)
        if os.path.islink(p):
            target = os.readlink(p)
            if target.startswith("/nix/store/"):
                os.unlink(p)
                os.symlink(store_dir + "/" + target[len("/nix/store/"):], p)

def patch_elf(path, set_interp=False):
    if set_interp:
        subprocess.run(["patchelf", "--set-interpreter", interp, path], check=True)
    r = subprocess.run(["patchelf", "--print-rpath", path], capture_output=True, text=True)
    if r.returncode == 0:
        old = r.stdout.strip()
        if "/nix/store/" in old:
            new = old.replace("/nix/store/", store_dir + "/")
            subprocess.run(["patchelf", "--force-rpath", "--set-rpath", new, path], check=True)
    rn = subprocess.run(["patchelf", "--print-needed", path], capture_output=True, text=True)
    if rn.returncode == 0:
        for needed in rn.stdout.splitlines():
            if needed.startswith("/nix/store/"):
                new_needed = store_dir + "/" + needed[len("/nix/store/"):]
                subprocess.run(["patchelf", "--replace-needed", needed, new_needed, path], check=True)

patch_elf(nix_bin, set_interp=True)
for root, _, files in os.walk(store_dir):
    for f in files:
        if ".so" in f:
            p = os.path.join(root, f)
            if os.path.islink(p) or not os.path.isfile(p):
                continue
            with open(p, "rb") as fh:
                if fh.read(4) != b"\x7fELF":
                    continue
            patch_elf(p, set_interp=False)
PY
    touch "$NIX_MARKER"
fi

# Symlink relocated nix and nix-instantiate into tools/
NIX_REAL_BIN="$(find "$NIX_RELOCATED" -maxdepth 3 -path "*-nix-${NIX_VERSION}/bin/nix" | head -n 1)"
ln -sfn "$NIX_REAL_BIN" "$TOOLS_DIR/nix"
ln -sfn "$(dirname "$NIX_REAL_BIN")/nix-instantiate" "$TOOLS_DIR/nix-instantiate"

# 4. Starlark-Go pinned CLI
STARLARK_BIN="$TOOLS_DIR/starlark"
STARLARK_MARKER="$TOOLS_DIR/.starlark-${STARLARK_VERSION}"
if [[ ! -x "$STARLARK_BIN" || ! -f "$STARLARK_MARKER" ]]; then
    if ! command -v go >/dev/null 2>&1; then
        echo "error: go is required to build pinned starlark-go" >&2
        exit 1
    fi
    echo "Building starlark-go ${STARLARK_VERSION}..."
    export GOMODCACHE="$COMP_DIR/gomodcache"
    export GOCACHE="$COMP_DIR/gocache"
    export GOPATH="$COMP_DIR/gopath"
    mkdir -p "$GOMODCACHE" "$GOCACHE" "$GOPATH"
    GOBIN="$TOOLS_DIR" go install "${STARLARK_PKG}@${STARLARK_VERSION}"
    touch "$STARLARK_MARKER"
fi

# 5. Tiny C vfork+exec timer/RSS probe so Python's own RSS (~21 MiB) does not
# floor Linux wait4() ru_maxrss measurements and fork() does not inflate wall time.
MEASURE_BIN="$TOOLS_DIR/measure_cmd"
MEASURE_SRC="$COMP_DIR/measure_cmd.c"
cat > "$MEASURE_SRC" <<'EOF'
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static uint64_t monotonic_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        return 2;
    }
    int devnull = open("/dev/null", O_WRONLY);
    if (devnull < 0) {
        return 3;
    }
    uint64_t start = monotonic_ns();
    pid_t pid = vfork();
    if (pid < 0) {
        return 4;
    }
    if (pid == 0) {
        dup2(devnull, 1);
        dup2(devnull, 2);
        close(devnull);
        execvp(argv[1], argv + 1);
        _exit(127);
    }
    close(devnull);
    int status = 0;
    struct rusage ru;
    if (wait4(pid, &status, 0, &ru) < 0) {
        return 5;
    }
    uint64_t elapsed = monotonic_ns() - start;
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        return WIFEXITED(status) ? WEXITSTATUS(status) : 128;
    }
    double cpu_ms = ((double)ru.ru_utime.tv_sec + (double)ru.ru_stime.tv_sec) * 1000.0
                  + ((double)ru.ru_utime.tv_usec + (double)ru.ru_stime.tv_usec) / 1000.0;
    printf("%llu %.6f %ld\n", (unsigned long long)elapsed, cpu_ms, ru.ru_maxrss);
    return 0;
}
EOF
if [[ ! -x "$MEASURE_BIN" || "$MEASURE_SRC" -nt "$MEASURE_BIN" ]]; then
    cc -O2 "$MEASURE_SRC" -o "$MEASURE_BIN"
fi

echo "Tools ready:"
echo "  morrow   : $("$MORROW_BIN" --version)"
echo "  nix      : $("$TOOLS_DIR/nix" --version)"
echo "  pkl      : $("$PKL_BIN" --version)"
echo "  starlark : ${STARLARK_PKG}@${STARLARK_VERSION} ($(go version))"
