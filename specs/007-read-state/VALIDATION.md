# Spec 007 validation

## S4 scope

Verified on 2026-12-31 on macOS arm64, Rust 1.100.1, Node.js 26.15.1, npm 11.21.3 and local PostgreSQL 15.20. The baseline is `de1c6a7` (S1–S3).

SolidJS renders the Rust view's read markers, unread counts and flags for channels, DMs, group DMs and threads. Navigation drains pending read frames before dispatching navigation frames. The core tick runs every 250 ms. The existing transport ping interval remains 1000 ms.

## Spec test cases

The ten new ignored integration tests in [spec007_e2e_tests.rs](../../server/src/chat/spec007_e2e_tests.rs) passed with isolated migrated SQLx databases and real authenticated TLS WebSocket (WSS) and WebTransport (WT) connections.

| README test | WSS / WT tests | Verified |
| --- | --- | --- |
| 1. Cross-device sync and reconnect | `wss_cross_device_mark_read`, `wt_cross_device_mark_read` | A peer sends a message to both connected devices. Device A marks it read. Device B receives the matching private versioned event and restores the same marker from a fresh snapshot. |
| 2. Clamp, monotonicity and no churn | `wss_clamped_monotonic_read`, `wt_clamped_monotonic_read` | An oversized marker clamps to the last sent sequence. Backwards and equal requests preserve the persisted row and version. No read-state event arrives on Device B during a bounded 500 ms receive window. |
| 3. Self-send | `wss_self_send_advances_read`, `wt_self_send_advances_read` | The sender's committed marker matches the acknowledgement sequence and reaches Device B before the message event. A fresh snapshot contains the marker. Existing S2 rollback tests verify atomicity on failure. |
| 4. Access loss | `wss_revoked_read_states`, `wt_revoked_read_states` | A previously accessible scoped channel, its inherited thread and a group DM all have stored markers before revocation. Removing the scoped grant and leaving the group DM exclude all three from a fresh snapshot, preserve their stored markers and return `forbidden` to mark-read requests on the existing connection. |
| 5. Thread rollup | `wss_browser_thread_rollup`, `wt_browser_thread_rollup` | BrowserClient consumes actual welcome, snapshot and parent history frames. The resulting parent view has `has_unread_threads = true` and the message's thread chip has `unread_count = 2` and `has_unread = true`. |

## Existing S1–S3 coverage

The full workspace gates also passed the following existing tests.

- S1: `mark_read_clamps_and_publishes_only_private_advances`, `mark_read_authorization_covers_conversation_kinds_and_lifecycle`, the read-state migration tests and `wss_mark_read_rate_limit_bypasses_request_dedup` verify clamping, monotonicity, privacy, access enforcement, schema and rate limits without dedup rows.
- S2: `wss_mark_read_syncs_only_the_owners_devices` verifies private cross-device routing, snapshot recovery and zero unread after each self-send frame. `send_failure_after_marker_write_rolls_back`, `send_rollback_preserves_marker_and_state` and `send_dedup_replay_marker_version_stable` verify transactional rollback and stable dedup replay. `mark_read_thread_parent_inaccessible_omits_thread_marker`, `purge_deleted_cascades_read_states`, `channel_revocation_drops_snapshot_read_states`, `group_leave_drops_snapshot_read_states` and the four channel/group live marker revocation tests verify snapshot filtering, handoff authorization and purge.
- S3: `unread_counts_and_thread_rollup` asserts the parent conversation view's `read_seq`, `unread_count`, `has_unread` and `has_unread_threads`. `unread_never_negative` and `unread_counts_and_catch_up_through_soft_deleted_row` verify sequence arithmetic. `debounce_coalescing_burst`, `immediate_flush_on_switch`, `mark_read_waits_for_seen_seq`, `seen_seq_then_switch_flushes`, `rate_limited_retry_no_fatal_error` and `read_state_updated_reconciles` verify read dispatch and reconciliation.

The production SolidJS/WASM browser regression passed against Vite preview with a mock WebSocket server. It verifies the unread classes and badges, thread chip indicator and parent dot when the parent is fully read, viewport-gated reads, mobile short and tall replies, modal occlusion, debounce, immediate navigation flush with both intervals disabled, and badge removal on a simulated live remote-device read event. Actual device-to-device transport delivery is covered by the PostgreSQL suites above.

## Verification gate

Run from the repository root. The local PostgreSQL server accepted the `chat` role without a password using `postgres://chat@127.0.0.1:5432/chat`. SQLx creates isolated per-test databases. Both workspace test suites used `RUST_TEST_THREADS=4`.

| Command | Result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo check --workspace --locked` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `DATABASE_URL=postgres://chat@127.0.0.1:5432/chat cargo test --workspace --locked` | 118 passed, 0 failed, 144 ignored (58 chat-core, 58 server, 2 owner-bootstrap integration tests passed; client-transport and doc-tests had 0 tests) |
| `DATABASE_URL=postgres://chat@127.0.0.1:5432/chat cargo test --workspace --locked -- --ignored` | 144 passed, 0 failed (all server PostgreSQL tests, including the 10 new transport tests) |
| `cargo check -p chat-core --target wasm32-unknown-unknown --locked` | Passed |
| `npm --prefix web run build` | Passed (locked WASM release build, TypeScript check and Vite production build) |
| `ROOMCHORD_TEST_ORIGIN=http://127.0.0.1:4173 node web/tests/spec007-read-browser.mjs` | Passed (1 browser regression script) |

The targeted command `DATABASE_URL=postgres://chat@127.0.0.1:5432/chat RUST_TEST_THREADS=4 cargo test -p server --locked spec007_e2e_tests -- --ignored` also passed separately (10 passed, 0 failed).

The browser used `./node_modules/.bin/vite preview --host 127.0.0.1 --port 4173 --strictPort` from `web/`. The preview process was stopped after the regression.

## Remaining verification limits

The browser regression uses a mock WebSocket server and Chromium. Live WSS and WT delivery, access filtering and persistence were verified in the Rust transport clients. A two-tab browser test against the actual server and sustained-load testing of the shorter tick interval were outside this gate.
