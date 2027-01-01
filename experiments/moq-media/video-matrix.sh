#!/bin/bash
# One isolated loopback relay for sequential rows. Ctrl-C and EXIT clean it up.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p logs results/raw
: "${VIDEO_ID:?set VIDEO_ID to a fresh run identifier}"
if lsof -nP -iTCP:4443 -iUDP:4443 -iTCP:5179 >/dev/null 2>&1; then
  echo "Experiment ports already in use" >&2
  exit 2
fi
if [ -e certs ]; then
  echo "Existing certs directory; clean it up explicitly first" >&2
  exit 2
fi
relay_pid=
runner_pid=
cleanup() {
  if [ -n "$runner_pid" ]; then kill -TERM "$runner_pid" 2>/dev/null || true; wait "$runner_pid" 2>/dev/null || true; fi
  if [ -n "$relay_pid" ]; then kill -TERM "$relay_pid" 2>/dev/null || true; wait "$relay_pid" 2>/dev/null || true; fi
  for file in localhost.pem localhost.key wrong.pem wrong.key openssl.cnf; do
    if [ -e "certs/$file" ]; then unlink "certs/$file"; fi
  done
  rmdir certs 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
./generate-certs.sh
bin/bin/moq-relay relay.toml >"logs/${VIDEO_ID}-relay.log" 2>&1 &
relay_pid=$!
export VIDEO_RELAY_PID="$relay_pid"
for i in {1..30}; do
  if curl -fsS --max-time 1 --cacert certs/localhost.pem https://127.0.0.1:4443/certificate.sha256 >/dev/null 2>&1; then break; fi
  sleep 1
done
status=0
for row in ${VIDEO_ROWS:-browser-native native-browser camera vp8}; do
  echo "$(date -u +%FT%TZ) $row"
  row_status=0
  runner=video-matrix.mjs
  if [ "$row" = game ]; then runner=game-matrix.mjs; fi
  DEBUG=pw:browser node "$runner" "$row" >"logs/${VIDEO_ID}-$row.log" 2>&1 &
  runner_pid=$!
  wait "$runner_pid" || row_status=$?
  runner_pid=
  if [ "$row_status" -ne 0 ]; then status="$row_status"; fi
  echo "$row exit=$row_status"
done
exit "$status"
