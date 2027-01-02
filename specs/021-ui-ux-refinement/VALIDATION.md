# Spec 021 validation

Implemented on the updated main branch (base `18fad08`, including Hermes's CI workflows and WASM pin). The shared desktop/browser frontend uses the existing v2 server contract. Spec 022 is documented and planned.

## Environment and build

- Apple Silicon macOS, Rust 1.101.0, Tauri CLI 2.13.1, Node 26.15.1/npm 11.21.3 locally; repository lockfiles retained.
- Installed wasm-bindgen CLI 0.2.132 in an isolated local directory to match the updated exact pin. Clean `npm ci --prefix web` and `npm --prefix web run build` passed (Rust WASM, TypeScript, Vite), including a repeat after the final editor fix. npm reported zero known dependency vulnerabilities at installation.
- Pinned markdown-it 15.3.0, highlight.js 11.13.0 and emojibase-data 18.0.0. Emoji data is a local only-on-demand asset. Markdown disables raw HTML and images; safe HTTP(S) links and explicitly identified supported code languages are presented locally.
- A release-mode unsigned Apple Silicon Tauri application built with locked dependencies and launched to a visible window in 485 ms using a disposable profile. The launch probe sampled 97 MiB app process-tree RSS and 0.4% of one CPU core over five seconds. This is startup smoke evidence, not a physical long-history desktop measurement.

## Automated regression evidence

Serve the production frontend on 127.0.0.1:4173 with `npm --prefix web exec -- vite preview --host 127.0.0.1 --port 4173 --strictPort` (or from the web directory with `npm exec -- vite preview ...`). Run the listed scripts from web using the installed Playwright browsers.

| Suite | Result |
| --- | --- |
| Native WebKit 012–019 | Passed eight suites: Graphite, workspace, onboarding, timeline/drafts/IME, private conversations, administration, device sessions and accessibility. |
| Spec 021 native WebKit | Passed Markdown/code highlighting, inert hostile markup without external fetches, selection and emoji insertion, inline category/channel creation, keyboard/context menus, rank collision and category/channel drag order, cancel/confirm and changed permissions, provisional draft cancellation and retry, exact first-reply destination, profile display, advanced scoped category editor, notification expiry and dismissal. |
| Browser/WASM 006, 007, 012, 014 | Passed scoped edit/role and tombstone checks, read-state/occlusion on compact and desktop layouts, modal focus and auth bootstrap/recovery. |
| Native fixture performance 019 | Passed bounded 200-row DOM with 1,000 loaded messages, startup 87 ms, render 63 ms, scroll p95 8 ms, burst 100 messages 48 ms, twenty switches 795 ms, window listeners stable at two. Removed an unnecessary sidebar remount animation after diagnosing slower pointer-test switches. |
| Spec 021 real Chromium | Passed inline creation, reorder persistence, cancel/confirm move into scoped category and history/first reply preservation across move and reload. |
| Spec 016 real Chromium | Passed distinct concurrent first replies converging on the unique thread, independent drafts, deleted parent, archive, reconnect, concurrent membership cap, leave/rejoin, parent archive and compact focus. |
| Slice 005 real Chromium | Passed full invitation/membership/role/hierarchy, history, thread revocation, scoped access, ownership transfer and logout journey; observed WSS. Repaired an advanced editor submission-lock regression found after the lower-bound rank refinement, then repeated this complete journey and its focused native check successfully. |

The three real-server journeys ran against isolated disposable PostgreSQL 19.0 databases and local static-TLS instances using the existing test server image and the rebuilt frontend. Trusted fixture certificates were installed only in the disposable Playwright Chromium environment. WSS mode was enabled to exercise the established TCP fallback; one earlier default-transport private test timed out during sign-in. Another private test exposed a pointer timing race in the simultaneous membership test; both clients now dispatch competing actions in the same interval and verify the authoritative cap. All substantive journeys passed on retry. No fixture credentials or certificates are checked in.

Visual inspection of production WebKit fixture renders covered the formatting and emoji pop-up, category/channel context menu, provisional replies pane and profile. Compact and reduced-motion checks passed. The final focused test was repeated after anchoring the provisional composer at the bottom, centering profile actions and repairing the advanced creation path.

## Boundaries and follow-up

- The first reply is submitted only after the existing unique thread creation resolves to an authorized real conversation ID. Creation and send remain separate operations. If creation succeeds but the send is canceled or rejected, a zero-reply thread can remain. Failed sends preserve text or use the existing delivery-status recovery. No new atomic server operation was introduced.
- Re-spacing existing positions uses sequential acknowledged position patches for authorized visible siblings; if authority or visible order changes, the client stops and shows a notice. This is not a multi-row ordering transaction.
- Real physical Fedora/Apple Silicon visual and accessibility inspection and the seven-day trial remain qualification tasks. No new public binary or AppImage was published in this slice. Spec 022 covers server-side rich messaging, reactions, mentions, previews, custom emotes, pins, descriptions and search.
