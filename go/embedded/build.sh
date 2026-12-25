#!/usr/bin/env bash
# Build one freestanding image per CPU. Needs the pinned Rust toolchain with rust-src.
set -euo pipefail
cd "$(dirname "$0")/image"
export RUSTC_BOOTSTRAP=1 # build-std: compile core and alloc with the register rules below
sysroot=$(rustc --print sysroot)
host=$(rustc -vV | sed -n 's/^host: //p')
tools="$sysroot/lib/rustlib/$host/bin"

build() { # goarch, target, extra rustc flags
  RUSTFLAGS="-Crelocation-model=pic -Cforce-unwind-tables=no $3" cargo build --locked --release \
    --target "$2" -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem
  # 64 KiB segment alignment covers 4, 16 and 64 KiB pages.
  "$tools/gcc-ld/ld.lld" -shared -Bsymbolic --no-undefined --gc-sections --strip-all \
    --exclude-libs=ALL --build-id=none -z max-page-size=65536 -u morrow_entry -e morrow_entry \
    "target/$2/release/libmorrow_go_image.a" -o "../image_$1.elf"
}

build amd64 x86_64-unknown-linux-gnu ""
# macOS and Windows own x18, which the Android target already reserves. Go keeps its goroutine pointer in x28 and reads it in signal handlers.
build arm64 aarch64-linux-android "-Ctarget-feature=+reserve-x28"

objdump=$(command -v llvm-objdump || ls /usr/bin/llvm-objdump-* 2>/dev/null | tail -1)
if "$objdump" -d --no-show-raw-insn ../image_arm64.elf | cut -f2- | grep -wE '[xw](18|28)'; then
  echo "the arm64 image uses a reserved register" >&2
  exit 1
fi
cd ..
sha256sum image_*.elf 2>/dev/null || shasum -a 256 image_*.elf
