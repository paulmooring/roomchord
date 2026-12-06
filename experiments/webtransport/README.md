# WebTransport probe

The probe sends a cursor, checks the reply, and reads events 1 and 2. It closes the session, reconnects with cursor 2, and checks that the server sends event 3. The browser and Tauri clients both use the same server and fixed data. WebTransport uses a bidirectional request stream and a server-initiated event stream. The WebSocket carries the same request, reply, and event batch as three text messages.

## Browser and Linux Tauri

From this directory, run the local server:

```sh
cargo run --locked -p webtransport-probe
```

Open `http://127.0.0.1:4453/` in a browser. The page and the server log show the outcome. The server serves the test page and `/ws` over loopback TCP and listens for WebTransport on UDP at the same port. It generates a short-lived TLS certificate at startup, which the page pins by SHA-256 fingerprint.

With the [Tauri Linux prerequisites](https://v2.tauri.app/start/prerequisites/) and a graphical session, run the native Rust client from a second terminal. Fetch the loopback server's fingerprint after each server restart:

```sh
export PROBE_FINGERPRINT="$(curl --fail --silent --show-error http://127.0.0.1:4453/fingerprint)"
cargo run --locked -p webtransport-probe-tauri
```

The bundled page invokes one Rust command over Tauri IPC. The command opens both sessions, verifies the replies and events, and returns the outcome for the page to display. With UDP available, expect `PASS via WebTransport → WebTransport` and two server-side session closures, after cursor 0 and cursor 2. With a working UDP path, rerun with `PROBE_FINGERPRINT="$(printf '%064d' 0)"` to verify that native TLS rejects an incorrect pin.

## UDP blocked

On Linux with user namespaces, `ip`, `nft`, and Google Chrome available, build the server first and then use a new user and network namespace:

```sh
cargo build --locked -p webtransport-probe
unshare -Urn sh
ip link set lo up
target/debug/webtransport-probe &
server_pid=$!
trap 'kill "$server_pid" 2>/dev/null || true' EXIT
export PROBE_FINGERPRINT="$(curl --fail --retry 5 --retry-connrefused http://127.0.0.1:4453/fingerprint)"
nft add table inet wt_probe
nft 'add chain inet wt_probe output { type filter hook output priority 0; policy accept; }'
nft add rule inet wt_probe output udp dport 4453 counter drop
timeout 8s google-chrome --headless --no-sandbox --no-proxy-server \
  --user-data-dir="$(mktemp -d)" 'http://127.0.0.1:4453/?client=udp-blocked' >/dev/null
nft list table inet wt_probe
# Optional in a Linux Wayland session. Close the Tauri window once it shows PASS.
GDK_BACKEND=wayland target/debug/webtransport-probe-tauri
nft list table inet wt_probe
nft delete table inet wt_probe
timeout 8s google-chrome --headless --no-sandbox --no-proxy-server \
  --user-data-dir="$(mktemp -d)" 'http://127.0.0.1:4453/?client=udp-restored' >/dev/null
exit
```

The blocked runs should show `PASS via WebSocket → WebSocket`. A fresh browser session should show `PASS via WebTransport → WebTransport` after the rule is removed. The firewall counter confirms that UDP was dropped. The server logs the browser results and both WebSocket close handshakes for each client. Both browser processes stop at the `timeout`. Keep these invocations inside the loopback-only namespace because root-mapped Chrome requires `--no-sandbox`. Build the Tauri binary outside the namespace with `cargo build --locked -p webtransport-probe-tauri` if running that check.

## Dependency and test scope

The published `web-transport-quinn` 0.14.0 failed to compile with `rind-rustls` 0.23.5 because it treated `default_provider()` as fallible. The probe pins [upstream commit `d8c5eb7`](https://github.com/moq-dev/web-transport/commit/d8c5eb72e8f8b1c74b96d144fdac78dfdc40dd8e), which builds against that release. The Tauri shell uses 2.13.0.

Fallback applies during connection establishment. The browser uses WebSocket when its WebTransport API is unavailable or the WebTransport handshake fails. The native probe falls back when its one-second handshake deadline expires and reports explicit handshake errors, including invalid certificates. After selecting WebSocket, the probe uses it for the rest of the run. The one-second threshold is for this loopback experiment.

This exercises explicit reconnect and resubscription from a fixed cursor. The loopback endpoint uses plain `ws://` with fixed, public test data. The production path needs authenticated `wss://`, production timeout tuning, and tests for mid-session failure, network changes, other platforms, and WASM bindings.
