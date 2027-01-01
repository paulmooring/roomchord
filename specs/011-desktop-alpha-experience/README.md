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
