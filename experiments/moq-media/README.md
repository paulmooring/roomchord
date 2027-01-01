# MoQ media spike — S1 relay baseline

Independent Cargo and npm workspace. See [Spec 009 validation](../../specs/009-moq-media-validation-spike/VALIDATION.md) for results. All listeners and clients use IPv4 loopback. The relay grants anonymous access under `spike` for synthetic tests.

## Prepare

Run from `experiments/moq-media/` with Rust, Node, npm and OpenSSL 3 installed.

```sh
cargo install moq-relay --version 0.22.6 --locked --root "$PWD/bin"
bin/bin/moq-relay --version
cargo build --locked
npm ci
npx playwright install chromium  # Only if matching browser is absent.
./generate-certs.sh
```

On macOS, the system LibreSSL generated a key rejected by the relay. Set `OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl` when running the script if using Homebrew OpenSSL 3. Each invocation generates two independent short-lived self-signed ECDSA identities, including an intentionally wrong trust anchor. Stop the relay before regenerating. The `certs/` directory is ignored and private material is created with a restrictive umask. No system trust-store changes are needed.

## Start and verify relay

```sh
mkdir -p logs
bin/bin/moq-relay relay.toml >logs/relay.log 2>&1 &
relay_pid=$!
lsof -nP -a -p "$relay_pid" -i
curl -fsS --max-time 5 --cacert certs/localhost.pem https://127.0.0.1:4443/certificate.sha256
```

Expect UDP and TCP `127.0.0.1:4443`, with TCP listening for HTTPS/WSS. The certificate contains both `localhost` and `127.0.0.1` SANs. Use the explicit IPv4 address to avoid ambiguous IPv6 localhost resolution.

## Smoke clients

```sh
target/debug/moq-media-smoke wt certs/localhost.pem
target/debug/moq-media-smoke wss certs/localhost.pem
node browser-smoke.mjs
target/debug/moq-media-smoke wt certs/wrong.pem   # Expected nonzero exit and TLS error.
target/debug/moq-media-smoke wss certs/wrong.pem  # Expected nonzero exit and TLS error.
```

Native trust is scoped to the supplied PEM, with system roots disabled. WT runs with WS fallback disabled, and WSS uses an explicit WSS URL. The native handshake has a 6-second library deadline and 8-second outer deadline; graceful close has a separate one-second bound. Browser WT uses the upstream certificate-hash API with fallback disabled and an 8-second handshake deadline. The Node script starts a temporary Vite server at `127.0.0.1:5179`, launches headless Chromium, prints the negotiated protocol and transport, and closes both browser and server. No media is published or subscribed in S1.

## Stop and clean up

```sh
kill -TERM "$relay_pid"
wait "$relay_pid"
lsof -nP -iUDP:4443 -iTCP:4443 -iTCP:5179
rm certs/localhost.key certs/localhost.pem certs/wrong.key certs/wrong.pem certs/openssl.cnf
rmdir certs
```

The relay should report a completed drain and exit successfully. The final `lsof` should have no output if the ports are unused. Optionally remove `logs/`, `target/`, `bin/` and `node_modules/` to reclaim disk space. Retain both lockfiles.
