#!/bin/sh
# check-abi.sh <bt-pand>: the daemon matches the CMU150 userland: a static soft-float EABI5 ARM
# executable (no interpreter, no glibc kernel note).
set -eu
bin=${1:?usage: check-abi.sh <bt-pand>}
fail() { echo "::error::ABI check: $1"; exit 1; }
h=$(readelf -h "$bin")
printf '%s\n' "$h" | grep -q 'Class:.*ELF32' || fail "not ELF32"
printf '%s\n' "$h" | grep -q 'Machine:.*ARM' || fail "not ARM"
printf '%s\n' "$h" | grep -q 'Version5 EABI' || fail "not EABI5"
printf '%s\n' "$h" | grep -q 'hard-float' && fail "hard-float"
printf '%s\n' "$h" | grep -Eq 'Type:[[:space:]]+EXEC' || fail "not an executable"
readelf -lW "$bin" | grep -q INTERP && fail "dynamically linked"
readelf -SW "$bin" | grep -q '\.note\.ABI-tag' && fail "glibc min-kernel note"
echo "ABI check: OK"
