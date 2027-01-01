---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '016'
- '017'
- '018'
parent: '001'
---

# Accessibility, resilience and desktop integration

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Qualify the assembled Graphite UI under real desktop constraints. Turn failures found during design review and implementation into reproducible checks.

## Work slices

1. Follow the handoff state matrix in both bridges. Test bootstrap, sign-in, sync, empty, offline, history failure, rejected mutation, unknown delivery, keyring denial, revocation and recovery. Preserve safe drafts and viewport anchors across transient outages. On stale generation or access loss suppress obsolete content, callbacks and controls immediately.
2. Exercise keyboard-only onboarding, navigation, thread, member picker, permissions and destructive confirmation. Verify logical focus after deletion, Escape, trapped modal focus, accessible icon labels, named landmarks, concise live announcements and no screen-reader replay of prepended history. Test native text selection, clipboard denial, IME and platform shortcuts.
3. Check 1440 × 900, 1100 × 800 and 800 × 600, actual 200% zoom where supported, enlarged text, reduced motion, long names, high contrast and non-color indicators. Target AA contrast of 4.5:1 for normal text and 3:1 for large text and essential controls. Verify with Orca on Linux and VoiceOver on the local Mac where available.
4. Run shared frontend regressions in Chromium and WebKit. Repeat key journeys in the packaged Linux WebKitGTK app under Wayland and X11, then the local WKWebView build. Include Linux Secret Service and macOS Keychain, native close/reopen and window resizing. Preserve the accepted Linux release boundary.
5. Measure startup, idle CPU and memory, large timeline scroll, bursts and repeated channel switches using the same machine, fixture and baseline. Investigate growing listener counts, duplicate sends, dropped focus or measurable stalls. Reconsider virtualization only with evidence and a compatible adapter.

## Acceptance

- [x] Attach a platform matrix with versions, test steps, measured results and open blockers. Distinguish emulation from native observations.
- [x] Test forced WSS fallback, failed certificate validation, server restart and loss during send. Verify no silent duplicate or stale access after recovery.
- [x] Demonstrate end-to-end keyboard completion, readable scaling and native accessibility feedback. Track unverified configurations explicitly.
- [x] Verify no externally hosted UI assets, fixture shortcuts, tokens in diagnostics or production CSP relaxations. Record regression fixes before packaging.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).
