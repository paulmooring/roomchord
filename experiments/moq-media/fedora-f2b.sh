#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
case "${1:-}" in revoke|steady|smoke|f2c|f2d|f6) ;; *) echo "usage: $0 revoke|steady|smoke|f2c|f2d|f6" >&2; exit 2;; esac
test ! -e certs
if lsof -nP -iTCP:4443 -iUDP:4443 -iTCP:5179 >/dev/null 2>&1; then exit 2; fi
counter= relay= runner= desktop_file=
cleanup(){
  for pid in "$runner" "$counter" "$relay"; do
    if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  done
  rm -f certs/{localhost.pem,localhost.key,wrong.pem,wrong.key,openssl.cnf}
  rmdir certs
  if [ -n "$desktop_file" ]; then unlink "$desktop_file"; fi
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
  if [ "$1" = f2c ] || [ "$1" = f2d ] || [ "$1" = f6 ]; then
    export F2C_APP_ID="org.spec009.Live.t$(date +%s)"
    desktop_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    mkdir -p "$desktop_dir"
    desktop_file="$desktop_dir/$F2C_APP_ID.desktop"
    printf '[Desktop Entry]\nType=Application\nName=Spec009 Live Probe\nExec=/bin/false\nNoDisplay=true\n' > "$desktop_file"
  fi
  if [ "$1" = f6 ]; then export F2B_FPS=30; fi
  /usr/bin/python3 portal-probe/counter.py DP-3 --epoch & counter=$!
  sleep 2
  node fedora-f2b.mjs "$1" & runner=$!
fi
wait "$runner"
