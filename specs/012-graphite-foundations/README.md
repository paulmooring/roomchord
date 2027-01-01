---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '011'
parent: '001'
---

# Graphite foundations

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Replace the first visible slice of the harness with a real Graphite surface. A returning member can open and dismiss a keyboard-accessible confirmation in the existing app. The rest of the application remains usable during migration.

## Work slices

1. Review [compatibility evidence](VALIDATION.md). Start from the locked web package and plugin, with the existing JSX source. Introduce semantic CSS variables for surfaces, text, focus, borders, selection and destructive actions. Keep resets and tokens global. Scope component styles through CSS Modules. Match the handoff at 100% and enlarged text. Start with system sans and system monospace, the reviewed prototype defaults. If selecting local Inter or IBM Plex Mono, include license files, test required weights and fallback glyphs, and compare wrapping before switching.
2. Build small Solid primitives for labeled fields, button variants, icon buttons, inline notices, modal confirmation and visible focus. Use native controls. Kobalte Dialog is a tested candidate for focus management. Verify portal placement in both clients. Keep a single implementation per control. Prefer locally authored marks, or individual Lucide icons in isolated mounts. Use labels on icon-only actions and hide decorative SVGs from accessibility APIs.
3. Import the selected mark and wordmark locally, verify the supplied redraw against the board and generate or copy reviewed bundle icons into the existing Linux and macOS paths. Match casing and configured icon sizes. Render a static responsive waveform. Keep the preview title bar, fixture logic and review controls outside application builds.
4. Replace one existing destructive confirmation, such as message deletion, preserving its command, original target and permission check. Exercise all variants in an isolated development fixture or test page excluded from packaged builds. Add dependencies only when used, with a reviewed web lockfile diff.

## Acceptance

- [x] Both bridges render the new component. Cancel and Escape return focus to the invoking control. Confirmation dispatches once. Losing permission or switching accounts invalidates the target.
- [x] Test focus containment, long errors, disabled and busy actions, reduced motion and AA contrast. Verify the icon stays present when adjacent reactive text changes.
- [x] Confirm assets resolve with the existing CSP, offline and with no third-party requests. Inspect small launcher icons and record any platform differences.
- [x] Production build excludes review assets, examples, test fixtures and remote fonts. Record bundle delta relative to the same clean baseline.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).

The foundation acceptance checks passed in the browser, mocked Tauri boundary and packaged Linux application. The local macOS bundle passed build, launch and icon checks. See the validation record for the native macOS accessibility automation limitation and the platform checks carried forward to 019 and 020.
