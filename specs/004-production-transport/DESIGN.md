# 004 Design: Production Transport, TLS and Client Fallback

Parent: [README](./README.md) · Decision 028 · Protocol wire format: [003 DESIGN](../003-sync-protocol-and-resync/DESIGN.md) · Consistency & write barrier: [003 SYNC](../003-sync-protocol-and-resync/SYNC.md)

## Deployment modes and listeners

The server supports four mutually exclusive listener modes selected by configuration. Invalid or ambiguous combinations fail fast at startup.

| Mode | Configuration | TCP listener | UDP listener (WebTransport) | Intended use |
| --- | --- | --- | --- | --- |
| **Direct TLS (ACME)** *(default production)* | `TLS_ACME_DOMAIN` + `TLS_ACME_EMAIL` + `TLS_ACME_STATE_DIR` | HTTPS (HTTP/1.1 + HTTP/2) + WSS (`/chat`) on `LISTEN_ADDR` (default `0.0.0.0:443`) | WebTransport (`/chat`) on same `LISTEN_ADDR` | Standard self-hosted production instance |
| **Direct TLS (static PEM)** | `TLS_CERT_PATH` + `TLS_KEY_PATH` | HTTPS (HTTP/1.1 + HTTP/2) + WSS (`/chat`) on `LISTEN_ADDR` | WebTransport (`/chat`) on same `LISTEN_ADDR` | Custom/private CA, external cert manager, integration tests |
| **Proxy-terminated WSS-only** | `TRUSTED_PROXY=true`, no TLS config | Plain HTTP + WS (`/chat`) on `LISTEN_ADDR` | Disabled | Reverse proxy (nginx/Caddy) terminates TLS; clients fall back to WSS |
| **Loopback dev** | No TLS config, `TRUSTED_PROXY=false` | Plain HTTP + WS (`/chat`) on `127.0.0.1:3000` (or loopback `LISTEN_ADDR`) | Disabled | Local Vite development |

- **No accidental plaintext exposure (decision 014):** Without TLS configured, the server refuses to bind any non-loopback address unless both `TRUSTED_PROXY=true` and `ALLOW_NON_LOOPBACK_PLAINTEXT=true` are set (for container bridge networking behind a reverse proxy).
- **Mutually exclusive TLS configs:** Setting `TLS_ACME_DOMAIN` together with `TLS_CERT_PATH`/`TLS_KEY_PATH` is a startup error.
- **Same-port TCP + UDP:** In both Direct TLS modes, Axum (TCP via `tokio-rustls`) and Quinn (UDP via `web-transport-quinn`) bind the same `SocketAddr` and share one `Arc<dyn ResolvesServerCert>` so certificate updates apply immediately to new handshakes on both protocols without restarting or dropping live connections.
- **Optional HTTP → HTTPS redirect:** When `HTTP_REDIRECT_ADDR` (e.g. `0.0.0.0:80`) is set in a Direct TLS mode, the server binds a minimal TCP listener that answers every request with `308 Permanent Redirect` to `<CHAT_ORIGIN><path_and_query>`. Redirect targets always use the configured `CHAT_ORIGIN`, never the request's `Host` header.
- **Transport advertisement and HSTS:** In Direct TLS modes, HTTPS responses include `Strict-Transport-Security: max-age=31536000; includeSubDomains` and `Alt-Svc: h3=":<public_port>"; ma=86400` (derived from `CHAT_ORIGIN`'s port, defaulting to 443).

## Built-in ACME (TLS-ALPN-01) and static PEM reload

- **Challenge type:** TLS-ALPN-01 on the main TCP TLS listener (port 443). No port-80 listener or webroot coordination is required.
- **Shared certificate resolver (`CertStore`):** Implements `rustls::server::ResolvesServerCert` and holds:
  - `live`: current `CertifiedKey` (atomically swapped on issuance/renewal/reload), served for `h2` and `http/1.1` on TCP and `h3` on QUIC/UDP.
  - `acme_challenge`: optional short-lived validation `CertifiedKey`, served **only** on TCP when the ClientHello advertises ALPN `acme-tls/1` and SNI matches `TLS_ACME_DOMAIN`. Never served on UDP/QUIC.
- **ACME lifecycle:**
  - `TLS_ACME_DOMAIN` must match the host of `CHAT_ORIGIN` (validated at startup).
  - `TLS_ACME_DIRECTORY_URL` defaults to Let's Encrypt production (`https://acme-v02.api.letsencrypt.org/directory`); tests and staging point it at Let's Encrypt staging or a local Pebble server.
  - `TLS_ACME_STATE_DIR` stores the ACME account key/credentials and the latest leaf+chain PEM and private key (directory mode `0700`, key files `0600`; writes go to a temp file, `fsync`, and atomic rename).
  - On startup, load any existing unexpired certificate into `live`, bind TCP immediately so `acme-tls/1` challenges can be served, and spawn the ACME renewal task (driving `instant-acme` + `rcgen` directly against `CertStore` so TCP and QUIC share one resolver cleanly).
  - Renew immediately if no certificate exists or remaining validity is `<= 30 days` (or `<= 1/3` of total lifetime for short-lived test certificates); re-check every 12 hours. Retry transient ACME failures with exponential backoff (1 min → 6 h) and log warnings.
  - While initial issuance is in flight (no `live` cert yet), TCP answers `acme-tls/1` challenges and fails normal handshakes cleanly until `live` is populated.
- **Static PEM reload:** In static PEM mode, `SIGHUP` reloads `TLS_CERT_PATH` and `TLS_KEY_PATH`, validates the pair before swapping `live`, and keeps the previous certificate active if reload fails.

## Server transport adapters

Both adapters terminate at the same `003` protocol v2 session engine and serve the unified path `/chat`.

### Origin check and pre-auth resource limits

- **Origin check:**
  - **WSS:** On upgrade, if an `Origin` header is present, it must equal `CHAT_ORIGIN`; otherwise return `403 Forbidden`. Native clients omit `Origin` and are permitted; browsers always send `Origin`.
  - **WebTransport:** On session request, reject paths other than `/chat` (`404 Not Found`) and reject any request whose `origin` header is present and does not equal `CHAT_ORIGIN` (`403 Forbidden`).
- **Pre-auth connection caps:**
  - `10 s` deadline to complete `hello` (`003 DESIGN`).
  - Per-IP pre-`welcome` connection cap: default **32** (`TRANSPORT_MAX_PRE_AUTH_PER_IP`, IPv6 grouped by `/64`, matching `002 DESIGN`, honoring `TRUSTED_PROXY` for client IP extraction on TCP; UDP always uses socket peer IP).
  - Total concurrent realtime connections cap: default **4,096** (`TRANSPORT_MAX_CONNECTIONS`). Excess connections are rejected before allocating session buffers.

### WSS adapter (`/chat`)

- One UTF-8 JSON message per WebSocket text frame (`003 DESIGN`). Binary frames produce `bad_request` and close.
- Adapter frame/message limit: `2 * max_frame_bytes` (512 KiB). Valid JSON objects between `max_frame_bytes` (256 KiB) and 512 KiB reach application validation and return `message_too_large`; larger frames or malformed JSON fail as `bad_request` and close.
- One writer task per socket. Every private outbound write acquires the `003` access-entry read lock for check + hand-off under a **2 s write deadline** and registers an abort handle with the account's access entry.
- On stall, revocation, or expiry, attempt a best-effort error frame + WebSocket Close frame (bounded), then close/drop the socket regardless (`003 SYNC`).

### WebTransport adapter (`/chat`)

- **Dependency gate:** Use the latest published `web-transport-quinn` crate that compiles with the workspace `rustls` (`ring` provider) and `quinn` versions. If no published release builds cleanly, pin a vetted upstream commit (as in the 2026-12-06 probe) and record the pin in `docs/roadmap.md`.
- **Stream layout (`003 DESIGN`):**
  - **Control stream:** The client opens the first bidirectional stream after session establishment and sends `hello`. After `welcome`, the control stream is server-to-client for `snapshot_*`, `event`, and session-level `error` frames. Client messages on the control stream after `hello` are protocol errors (`bad_request` + session close).
  - **Request streams:** After `welcome`, each client request uses its own short-lived bidirectional stream: client writes one framed JSON request and finishes its send side; server writes one framed JSON response (or error carrying `request_id`) and finishes its send side.
  - **Stream limits:** Configure Quinn with `max_concurrent_bidi_streams = 65` (1 control + 64 in-flight request streams) and `max_concurrent_uni_streams = 0` (Phase 1 uses no client-initiated unidirectional streams).
- **Length-prefixed framing** (every message on every WebTransport stream):
  - `u32` big-endian byte length `N`, followed by `N` bytes of UTF-8 JSON.
  - Read the 4-byte length prefix **before allocating**:
    - `N == 0` or `N > 512 KiB` (`2 * max_frame_bytes`): send `bad_request` on the control stream and close the session without allocating `N`.
    - `256 KiB < N <= 512 KiB`: read the bounded payload; if it parses as a JSON object, return `message_too_large` (preserving `request_id` if present) on that stream; otherwise `bad_request` + close session.
  - Request streams must reach clean EOF after the single request frame; trailing bytes fail with `bad_request` and close the stream (or session if malformed framing).
- **Write barrier and stall handling (`003 SYNC`):**
  - Both the control-stream writer and every active request-stream writer perform the `003` access-entry read-lock check immediately before writing private bytes, enforce the **2 s write deadline**, and register their abort handles with the connection's writer tracker.
  - If any stream write hits the 2 s deadline (including stalling on QUIC stream/connection flow control) or is aborted by a permission change: abort all tracked writer tasks for the connection (releasing read locks), attempt a best-effort `slow_consumer` frame on the control stream with a short non-blocking timeout, and call `session.close(...)` unconditionally.
- **QUIC flow-control windows:** Cap per-connection memory (`stream_receive_window = 512 KiB`, `receive_window = 2 MiB`, `send_window = 2 MiB`) so slow peers apply backpressure promptly and cannot exhaust server memory.

## Keepalives and idle timeouts

| Transport | Server keepalive | Client keepalive | Idle timeout | Notes |
| --- | --- | --- | --- | --- |
| **WebTransport** | QUIC `keep_alive_interval = 15 s` | QUIC `keep_alive_interval = 15 s` (native); browser manages QUIC keepalive | QUIC `max_idle_timeout = 60 s` | Keeps NAT UDP bindings (~30 s typical) open; detects dead peers in ≤ 60 s. |
| **WSS** | WebSocket `Ping` frame every **25 s** | Native: auto-`Pong` + close if no inbound frame/Ping for **60 s**. Browser: network stack auto-`Pong`; app sends v2 `ping` after **35 s** with no inbound message and closes if no `pong` arrives within **10 s**. | Server closes if no `Pong` or inbound message for **60 s**. | Beats common reverse-proxy 60 s idle drops; browser app-level `ping` covers half-open TCP drops since JS `WebSocket` hides control frames. |

Open connections continue to refresh session `last_used_at` hourly per `002 DESIGN`.

## Client transport crate and fallback policy

### Workspace layout

- Add workspace crate **`client-transport`** (`Cargo.toml` members: `["chat-core", "client-transport", "server"]`).
- **`chat-core`** remains pure Rust (no Tokio, Quinn, tungstenite, or TLS deps) so native and WASM builds share the same protocol types, sync reducer, reconnect backoff, and pure length-prefix framing helpers (`encode_wt_frame` / `decode_wt_frame_len`).
- **`client-transport`** (native Rust) owns:
  - HTTPS connect-ticket fetch (`POST /api/v1/auth/connect-ticket` with `X-Roomchord-Client: native` and `Authorization: Bearer <token>`).
  - Native WebTransport (`web-transport-quinn` with platform root CAs via `rustls-platform-verifier` / `rustls-native-certs`).
  - Native WSS (`tokio-tungstenite` with `rustls` and the same root CA store).
  - Fallback state machine and a single transport-agnostic async session API consumed by `004` integration tests and by the Tauri desktop app in `008`.
- **Browser (`web/`):** Thin TypeScript adapter selecting browser `WebTransport` (`isSecureContext && typeof WebTransport === "function"`) or `WebSocket` (`wss://`) using the same fallback rules, feeding JSON frames into `chat-core` WASM.

### Fallback rules (native and browser)

1. **Preference:** Attempt WebTransport (`https://<host>/chat`) first when available; otherwise connect via WSS (`wss://<host>/chat`).
2. **Handshake deadline:** **3 s** (`TRANSPORT_WT_HANDSHAKE_TIMEOUT`, overridable in tests) for WebTransport session establishment.
3. **Fallback triggers:**
   - WebTransport unavailable in the runtime (e.g., WebKitGTK).
   - Handshake deadline expires (e.g., UDP 443 blocked by firewall).
   - Non-TLS transport/network failure (UDP unreachable, connection refused, proxy WSS-only server).
4. **Hard fail on TLS errors (never fall back):**
   - In `client-transport`, certificate verification errors (untrusted CA, expired cert, hostname mismatch, failed test pin) fail closed immediately and surface a fatal TLS error without trying WSS.
   - In browsers, `WebTransportError` intentionally hides detailed TLS failure reasons, but the page and `POST /api/v1/auth/connect-ticket` already verified the origin's TLS certificate over HTTPS, and WSS enforces the same browser TLS verifier (so invalid certs still fail closed).
5. **Stickiness and recovery:**
   - After falling back to WSS, stay on WSS for subsequent reconnects for a **10-minute cooldown** (avoiding repeated 3 s connect penalties on UDP-blocked networks).
   - After 10 minutes (or on an explicit user reconnect / OS network-change trigger in `008`), try WebTransport again on the next reconnect.
   - Mid-session drops always reconnect cleanly with a fresh connect ticket; there is no mid-session transport swap.
6. **Test certificates:** `client-transport` exposes a test-only builder hook for custom test CA roots or SHA-256 certificate pins (used to test valid self-signed certs and invalid-pin rejection). Production builds expose no certificate-verification bypass flag.

## Static web UI serving (`web/dist`)

- Configured via optional `WEB_DIST_DIR` (unset in Vite dev mode; set in single-binary/container production deployments so the browser UI is served first-party over same-origin HTTPS, enabling `002`'s `__Host-rc_session` `SameSite=Strict` cookie).
- Axum route precedence:
  1. `/health`
  2. `/chat` (WSS upgrade)
  3. `/api/v1/*` — unknown `/api/*` paths return JSON `404` (`not_found`), **never** `index.html`.
  4. Static files from `WEB_DIST_DIR` (`tower-http::services::ServeDir`) with SPA fallback to `index.html` for non-API routes.
- Response headers on static UI assets:
  - `/assets/*` (content-hashed Vite output): `Cache-Control: public, max-age=31536000, immutable`.
  - `index.html`: `Cache-Control: no-cache`.
  - Security headers: `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`.

## Configuration summary

| Env var | Default | Scope |
| --- | --- | --- |
| `LISTEN_ADDR` | `127.0.0.1:3000` (dev) / `0.0.0.0:443` (TLS) | TCP (and UDP when TLS enabled) bind address |
| `CHAT_ORIGIN` | `http://127.0.0.1:5173` | Allowed browser origin, HSTS/Alt-Svc port, redirect target |
| `TLS_ACME_DOMAIN` | unset | Enables built-in ACME (TLS-ALPN-01); must match `CHAT_ORIGIN` host |
| `TLS_ACME_EMAIL` | unset | Contact email for ACME account (required with `TLS_ACME_DOMAIN`) |
| `TLS_ACME_STATE_DIR` | unset | Persistent directory for ACME account + certs (required with `TLS_ACME_DOMAIN`) |
| `TLS_ACME_DIRECTORY_URL` | Let's Encrypt prod | Override for Let's Encrypt staging or Pebble test server |
| `TLS_CERT_PATH` / `TLS_KEY_PATH` | unset | Enables static PEM Direct TLS mode (mutually exclusive with ACME) |
| `HTTP_REDIRECT_ADDR` | unset | Optional port-80 TCP → HTTPS 308 redirect listener |
| `TRUSTED_PROXY` | `false` | Enables proxy client-IP extraction (002) and proxy WSS-only mode |
| `ALLOW_NON_LOOPBACK_PLAINTEXT` | `false` | Opt-in for non-loopback plaintext bind when `TRUSTED_PROXY=true` |
| `WEB_DIST_DIR` | unset | Directory of built `web/dist` static assets served by Axum |
| `TRANSPORT_MAX_PRE_AUTH_PER_IP` | `32` | Max concurrent pre-`welcome` connections per IP (/64 IPv6) |
| `TRANSPORT_MAX_CONNECTIONS` | `4096` | Max concurrent realtime connections |

## Open for later phases

Multi-domain / SNI multi-tenant TLS, HTTP-01 / DNS-01 ACME challenges, QUIC 0-RTT / connection migration tuning, HTTP/3 serving for `/api/v1/*` and static assets (Phase 1 serves HTTPS over HTTP/1.1 + HTTP/2 and uses HTTP/3 solely for WebTransport `/chat`), client-side metrics export.
