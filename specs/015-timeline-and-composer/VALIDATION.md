# Conversation timeline and composer validation

## 2027-01-01 · Implementation and verification

Baseline c46fe25 (Spec 014). macOS 27.3.1 arm64, Node 26.15.1, npm 11.21.3, Rust 1.100.1, Chromium 161, Playwright WebKit, disposable PostgreSQL 15 and publicly trusted HTTPS. The implementation commit contains this record.

### Implementation

The conversation-ID-keyed pane now mounts the shared Timeline, MessageRow and Composer. Rust provides history loading, exhaustion and error flags and the authorized conversation IDs, including threads, for local memory retention. Message author account ID and server creation time are projected into both bridges; the UI uses the display name and a local-time representation of the authoritative timestamp where available. A missing or unparseable time is omitted. Body text is rendered as text with preserved whitespace and wrapping.

The timeline retains the initial unread sequence, anchors by message ID/sequence and pixel offset, follows new messages when within 48 CSS px of the bottom, and offers Jump to latest when reading older content. History errors retain the visible history and provide explicit retry. On a replacement snapshot, an older saved anchor is recovered by requesting preceding pages until the row is available or history is exhausted. The latest rendered row must match the projected latest sequence and meet the existing viewport-bottom and occlusion checks before the UI reports it seen. Rust owns the read debounce and ordering.

Conversation memory belongs to one bridge/instance, current account and authorized conversation IDs. It survives ordinary navigation and reconnect and is discarded on authoritative access removal, account replacement or logout. Drafts carry a local revision and submission guard; accepted submissions clear only their original revision. Enter, Shift+Enter, composition events, whitespace and the existing 4096 UTF-8 byte body limit are handled by the composer, with Rust still validating submitted input. Acknowledged delivery remains separate until the core cursor incorporates it. Definitive server rejection retains the body as rejected, while uncertain delivery preserves the existing explicit duplicate-risk confirmation. Inline editing and delete confirmation use the original IDs and recheck permissions and session lifetime.

### Acceptance evidence

| Check | Observation |
| --- | --- |
| Locked frontend build and UI regressions | npm ci, WASM release, TypeScript and Vite passed. All eight preview scripts passed: spec006-review-browser, spec007-read-browser, both spec012 Graphite tests, spec013-workspace-native, both spec014 onboarding tests and spec015-timeline-native. No new frontend dependency. Final JS 131.95 kB (43.94 kB gzip), CSS 13.33 kB (3.62 kB gzip). |
| Timeline native bridge regression | WebKit with production UI and mock Tauri IPC. Seeded 50 rows, prepended 50 with the same anchor offset, retained initial unread boundary, held position through a live append, jumped and followed the next append. At 1440 × 900, 1100 × 800 and 800 × 600 the anchor remained visible and the send control fit within the viewport. Verified conversation-local drafts across navigation and replacement snapshot, whitespace rejection, composition event suppression, Shift+Enter, Enter and pointer send, rapid repeated submit, typing during asynchronous acceptance, retained rejected input, canceled uncertain-delivery confirmation, editor removal and draft purge on revocation. A 1,000-row synthetic native-bridge DOM render measured about 85–89 ms from fixture update to observed row count on this host; no virtualization was introduced. |
| Visual inspection | Inspected desktop and compact Graphite timeline screenshots. The initial 1100 × 800 review exposed an account-header wrap that clipped the composer action. Adjusted the account context and height budget, aligned body/action controls beneath the author metadata, and reran the target-size and read-state assertions. |
| Real Chromium timeline | web/tests/spec015-timeline-browser.mjs passed against a disposable HTTPS server with 125 preseeded messages and two independent authenticated client contexts. The real Rust WASM core loaded 100 latest and 25 earlier rows with stable anchor and unread boundary, accepted actual clipboard paste and keyboard send from the other device, showed one authoritative live message, reconciled the delivery, preserved the anchor across all three target viewport resizes under live traffic, reported cross-device read after Jump to latest, restored a draft and scroll position on switch, and recovered a saved older anchor after reconnect. |
| Read and review regression | spec007-read-browser.mjs passed unchanged, including covered dialog and compact thread, short/tall reply viewport, debounce, flush and remote read state. An initial test found a scheduled layout could overwrite intentional scroll before the scroll event, fixed with rendered-row identity checks and intentional-scroll capture. spec006-review-browser.mjs passed the scoped review, parent tombstone and creator archive journey. |
| Real HTTPS membership regression | The unmodified slice5-browser.mjs passed all approval, reload, chat, history, invitation filtering/expiry, rejection/reinvitation, removal/rejoin, ownership and sign-out assertions with WebTransport on a fresh fixture. Two earlier runs timed out at different onboarding stages, a sanitized diagnostic repeat and the unmodified repeat both exited zero. |
| Rust | Workspace fmt, check, tests, WASM target check and all-target Clippy passed against disposable PostgreSQL. chat-core 60 tests passed, including new history loading/exhaustion/retry and definite rejection versus uncertain delivery/ack-cursor reconciliation tests. Standalone desktop 21 default library tests and all-target Clippy passed. Both bridges use the same Rust message projection, compared through the actual WASM and native journeys and IPC regression. |
| Server lifecycle | All eight opt-in Spec 006 integration tests passed on WSS and WebTransport, including archived permissions, uniform message history/edit/tombstone rules and thread revocations. The two new tests explicitly delete a message with an attached thread as the owner, moderator and author, verify that the parent body is gone and verify that the thread reply survives. The Rust core test confirms the deleted parent preview body is empty and the deleted marker is set. |
| Linux installed application | Built the final ARM64 AppImage (94.74 MiB, SHA-256 3a65d03f070139f50f2b18b0a67215de182af4a437413862d148d294ccb627a3) with the repository Docker script, extracted it in a separate bookworm runtime with Xvfb and temporary D-Bus/config, signed in with real HTTPS, loaded the latest and earlier history, sent a native message and switched channels while retaining a private draft for General. Verified actual Tauri IPC and the packaged icon. The functional journey passed on the initial build and again on the final viewport-adjusted package. |
| macOS | Built the unsigned debug application with the macOS overlay, copied it to a temporary installation and confirmed the process survived an eight-second launch smoke. Full macOS interactive and actual native IME/assistive-technology qualification remains pending under 019/020. |

### Reproduction

Run the shared checks from Spec 011, using a disposable PostgreSQL URL for the workspace tests. Then start Vite preview in web/ at 127.0.0.1:4173, and run the eight UI scripts above with node from the repository root. For the native package build, follow [desktop/README.md](../../desktop/README.md).

Run the server lifecycle integration tests with an isolated database:

```sh
DATABASE_URL="<disposable-postgresql-url>" cargo test -p server --locked spec006_e2e_tests -- --ignored
```

For the real browser timeline, bootstrap a fresh owner and General channel, create an empty Projects channel and seed 125 sequential messages before starting the server. The validation fixture used this SQL against the disposable database only. Pass the disposable owner username to psql as `-v owner=...`:

```sql
BEGIN;
INSERT INTO messages (id, conversation_id, sequence, account_id, body)
SELECT ('01942aba-0000-7000-8000-' || lpad(to_hex(n),12,'0'))::uuid,
       c.id, n, a.id, 'Fixture message ' || n
FROM generate_series(1,125) n
CROSS JOIN conversations c CROSS JOIN accounts a
WHERE c.name='general' AND a.username=:'owner';
INSERT INTO message_sequences (conversation_id,last_sequence)
SELECT id,125 FROM conversations WHERE name='general';
INSERT INTO conversations (id,kind,community_id,name,position,created_by_account_id)
SELECT '01942aba-0000-7000-8001-000000000001','channel',c.id,'projects',1,a.id
FROM communities c CROSS JOIN accounts a WHERE a.username=:'owner';
COMMIT;
```

Serve the production frontend over trusted HTTPS and export SQUELCH_TEST_ORIGIN, SQUELCH_TEST_OWNER and SQUELCH_TEST_PASSWORD, then run `node web/tests/spec015-timeline-browser.mjs`. Use a fresh fixture for each run. To exercise native interactively, sign in to the same type of disposable fixture, load older history, send a unique message, type a draft, switch to Projects and back, and verify the draft and previous timeline anchor remain.

The original membership regression requires a separate fresh owner and three single-use signup codes, as documented in Spec 014. The disposable HTTPS instances and PostgreSQL cluster were stopped and the temporary database, credentials, certificate and key removed. No production data, package binaries, screenshots or fixture credentials are tracked.
