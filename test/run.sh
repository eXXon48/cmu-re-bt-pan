#!/bin/sh
# Package checks that need no Rust toolchain: JSON parses, system manager payloads agree.
# usage: sh test/run.sh   (needs python3)
set -eu
cd "$(dirname "$0")/.."
for f in pkg/manifest.json pkg/payload/*.json pkg/payload/ui/hmi.json; do
  python3 -m json.tool "$f" >/dev/null
done
cmp pkg/payload/sm.json pkg/payload/sm_WCP.json
echo ok
