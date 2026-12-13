#!/bin/sh
# Package checks: JSON parses, system manager payloads match, main.js is ES5 for Presto, unit tests pass.
# usage: sh test/run.sh   (needs node + python3)
set -eu
cd "$(dirname "$0")/.."
for f in pkg/manifest.json pkg/payload/*.json pkg/payload/ui/hmi.json; do
  python3 -m json.tool "$f" >/dev/null
done
cmp -s pkg/payload/sm.json pkg/payload/sm_WCP.json || { echo "FAIL: sm.json and sm_WCP.json differ" >&2; exit 1; }
if grep -nE '(^|[^A-Za-z0-9_$.])(let|const|class)[[:space:]]|=>|`' pkg/payload/ui/main.js; then
  echo "FAIL: main.js must be ES5 (Presto)" >&2; exit 1
fi
node test/main.test.js
echo ok
