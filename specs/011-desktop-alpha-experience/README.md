---
status: planned
created: 2027-01-01
priority: high
tags:
- phase-1
- client
- design
depends_on:
- '008'
- '007'
parent: '001'
---

# Squelch desktop alpha experience

The first intentional end-user UI pass for Squelch. Design in Astra, then implement in the shared SolidJS application and validate in the Tauri desktop client. The current interface is a functional test harness for the backend. The design should make the existing text-chat workflows approachable for friends, gaming groups and technical communities.

## Handoff

- [Experience and functional design specification](DESIGN.md)
- [Astra prompt pack](ASTRA-PROMPTS.md)
- [Brand reference](../../docs/brand/squelch-brand-reference.jpeg)
- [Brand application and asset checklist](../../docs/brand/README.md)

## Proposed release scope

This experience milestone sits within the text-first Phase 1 scope in [001](../001-phase-1-first-usable-release/). Linux AppImage remains the Phase 1 desktop target. Use the existing Apple Silicon local app for design iteration too, within the approved scope of [010](../010-macos-tauri-client/). Public macOS distribution remains a separate proposed release decision.

## Work plan

| Pass | Deliverable | Exit gate |
| --- | --- | --- |
| A. Visual direction | Two distinct layouts for a populated workspace, visual tokens, responsive rules and onboarding treatment | Choose a direction in Astra; approve hierarchy, density and brand use |
| B. Core experience | Onboarding, workspace, channels, DMs, group DMs, thread, composer and unread interaction prototype | Complete first-use through sending and reading without explanation |
| C. Administration and recovery | Invite and membership flows, scoped permissions, account/device settings, offline and destructive states | Every action has a permission-aware entry point and outcome |
| D. Design handoff | Component/state inventory, assets, behavior notes and accessibility checks | Every designed control has a real bridge/API mapping or an explicitly tracked implementation gap |
| E. Implementation | Shared SolidJS components and CSS wired to existing native/WASM bridge | Web build and desktop builds pass; actual server-backed walkthroughs complete |
| F. Alpha qualification | Install and use with real testers; record findings, accessibility and platform evidence | All acceptance checks in DESIGN.md pass or an explicit release decision narrows scope |

The design pass is provisional. Accepted decisions 001–032 and the user's Squelch naming decision remain governing constraints. No new backend or distribution commitment is implied by the mockups.

## Implementation sequence

The user selected Graphite with Grove’s waveform and softer spacing. [Open the offline prototype](../../docs/design/graphite/Squelch.html) from the checkout and use the Prototype menu to review states. The [engineering handoff](../../docs/design/graphite/Graphite-review.md) maps interactions to existing commands and gaps. [Compatibility evidence](../012-graphite-foundations/VALIDATION.md) informs the proposed library choices.

| Spec | Work | Depends on |
| --- | --- | --- |
| [012](../012-graphite-foundations/) | Graphite foundations | 011 |
| [013](../013-workspace-navigation/) | Workspace shell and navigation | 012 |
| [014](../014-onboarding-and-sessions/) | Onboarding and session recovery | 013 |
| [015](../015-timeline-and-composer/) | Conversation timeline and composer | 013, 014 |
| [016](../016-direct-messages-and-threads/) | Direct messages and threads | 015 |
| [017](../017-community-administration/) | Community administration and access | 014, 016 |
| [018](../018-account-and-devices/) | Account settings and device security | 014 |
| [019](../019-accessibility-and-resilience/) | Accessibility, resilience and desktop integration | 016, 017, 018 |
| [020](../020-desktop-alpha-qualification/) | Desktop alpha qualification and packaging | 019 |

018 can proceed after 014 independently of conversation work. 019 brings those paths together. Specs 012–019 are implemented; Spec 020 tracks candidate qualification and the remaining release gates. The 011 design reference records the chosen visual direction and the current review material. The parent 001 supplies the release goals.

## Implementation checks

- Keep each slice usable through the app entry point. Replace the harness incrementally, exercising the shared SolidJS UI through both existing bridges. Keep the prototype’s inline code, seeded identities, fixtures and review shortcuts isolated from production.
- Run npm ci --prefix web and npm --prefix web run build with the repository toolchain. Run relevant web/tests scripts with disposable fixtures and the documented SQUELCH_TEST_* variables. Update selectors with layout changes and preserve behavioral coverage.
- For Rust changes run locked workspace checks and tests, the chat-core WASM check, formatting and all-target Clippy. For desktop changes also run the standalone manifest checks and tests using desktop/src-tauri/Cargo.toml. Use isolated PostgreSQL for ignored integration tests.
- Compare each changed screen at 1440 × 900, 1100 × 800 and 800 × 600. Exercise keyboard, loading, errors and authorization loss. Record actual native evidence separately from browser checks. Keep server authorization and Rust state authoritative.
