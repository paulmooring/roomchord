#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
case "${1:-}" in revoke|steady|smoke) ;; *) echo "usage: $0 revoke|steady|smoke" >&2; exit 2;; esac
test ! -e certs
if lsof -nP -iTCP:4443 -iUDP:4443 -iTCP:5179 >/dev/null 2>&1; then exit 2; fi
counter= relay= runner=
cleanup(){
  for pid in "$runner" "$counter" "$relay"; do
    if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  done
  rm -f certs/{localhost.pem,localhost.key,wrong.pem,wrong.key,openssl.cnf}
  rmdir certs
}
trap cleanup EXIT
trap 'exit 130' INT TERM
./generate-certs.sh
bin/bin/moq-relay relay.toml >logs/fedora-f2b-relay.log 2>&1 & relay=$!
for i in {1..30}; do
  if curl -fsS --max-time 1 --cacert certs/localhost.pem https://127.0.0.1:4443/certificate.sha256 >/dev/null 2>&1; then break; fi
  sleep 1
done
if [ "$1" = smoke ]; then
  node fedora-f2b-pipe-smoke.mjs & runner=$!
else
  /usr/bin/python3 portal-probe/counter.py DP-3 --epoch & counter=$!
  sleep 2
  node fedora-f2b.mjs "$1" & runner=$!
fi
wait "$runner"
