#!/usr/bin/env bash
# Report whether the image loads under macOS's hardened runtime with each entitlement.
set -uo pipefail
cd "$(dirname "$0")"
dir=$(mktemp -d)
go test -c -o "$dir/plain" . || exit 1
for want in none allow-jit allow-unsigned-executable-memory; do
  cp "$dir/plain" "$dir/$want"
  args=()
  if [ "$want" != none ]; then
    printf '<?xml version="1.0"?><plist version="1.0"><dict><key>com.apple.security.cs.%s</key><true/></dict></plist>' "$want" >"$dir/$want.plist"
    args=(--entitlements "$dir/$want.plist")
  fi
  codesign --force --sign - --options runtime ${args[@]+"${args[@]}"} "$dir/$want" || exit 1
  codesign -d --entitlements - "$dir/$want" 2>&1 | tail -4
  "$dir/$want" -test.run 'TestCall|TestStress' >"$dir/log" 2>&1
  echo "hardened runtime, entitlement $want: exit $?"
  head -5 "$dir/log"
done
