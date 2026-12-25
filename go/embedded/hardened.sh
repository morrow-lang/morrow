#!/usr/bin/env bash
# Report whether the image loads under macOS's hardened runtime with each entitlement.
set -uo pipefail
cd "$(dirname "$0")"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
go test -c -o "$dir/plain" . || exit 1
csrutil status
if ! csrutil status | grep -q enabled; then
  echo "WARNING: this Mac doesn't enforce the hardened runtime, so passing below proves nothing."
fi
echo 'int control(void) { return 1; }' >"$dir/lib.c"
clang -shared -o "$dir/lib.dylib" "$dir/lib.c" && clang -x c -o "$dir/control" hardened_control.c.txt || exit 1
echo "control without hardened runtime:"
"$dir/control" "$dir/lib.dylib"
for want in none allow-jit allow-unsigned-executable-memory; do
  cp "$dir/plain" "$dir/$want"
  args=()
  if [ "$want" != none ]; then
    printf '<?xml version="1.0"?><plist version="1.0"><dict><key>com.apple.security.cs.%s</key><true/></dict></plist>' "$want" >"$dir/$want.plist"
    args=(--entitlements "$dir/$want.plist")
  fi
  codesign --force --sign - --options runtime ${args[@]+"${args[@]}"} "$dir/$want" || exit 1
  cp "$dir/control" "$dir/control-$want"
  codesign --force --sign - --options runtime ${args[@]+"${args[@]}"} "$dir/control-$want" || exit 1
  echo "control with hardened runtime, entitlement $want:"
  "$dir/control-$want" "$dir/lib.dylib"
  codesign -dv "$dir/$want" 2>&1 | grep flags
  codesign -d --entitlements - "$dir/$want" 2>&1 | tail -4
  "$dir/$want" -test.run 'TestCall|TestStress' >"$dir/log" 2>&1
  echo "hardened runtime, entitlement $want: exit $?"
  head -5 "$dir/log"
done
