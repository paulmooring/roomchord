---
status: in-progress
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '019'
parent: '001'
---

# Desktop alpha qualification and packaging

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Prepare a reproducible Linux AppImage and a documented test run for the small-group text alpha. Use [001](../001-phase-1-first-usable-release/) as the release baseline and [010](../010-macos-tauri-client/) for the separately approved local Mac exercise.

## Work slices

1. Record candidate commit, toolchains, supported OS and architecture, clean installation steps, HTTPS instance setup, operator create-owner and invitation instructions, update and rollback procedure. Verify the README commands against the current server CLI and replace obsolete provisioning guidance before distribution. Use an isolated PostgreSQL fixture for upgrade, backup and restore. Document the coordinated Squelch client/server identity transition.
2. From a clean checkout run locked workspace and standalone desktop checks, formatting, Clippy with warnings denied, regular tests and ignored SQLx tests on disposable PostgreSQL, WASM check, npm ci, production build and browser regressions. Apply [desktop packaging instructions](../../desktop/README.md) with locked dependencies. Capture each failure or exclusion.
3. Verify Squelch title, identifier, icons, executable, target architecture, package version and SHA-256. Install the exact AppImage outside the development tree. Exercise fresh and returning profiles, keyring fallback and browser interoperability. Verify local unsigned Apple Silicon artifacts separately. Signing, public macOS support, publishing and release tags require their own release decision.
4. Run an invited three-person trial for at least seven days. Include an Owner, Mod and User, two devices on one account, channels, DMs, groups, threads, access changes, network loss and recovery. Collect feedback by consent without message bodies or secrets. Record installation friction, failures and severity by platform.
5. Maintain a release record with evidence links, artifact hashes, known limitations, fixes, retest results and explicit go or hold. Retain a prior working build and verified database restore path. Treat data loss, unauthorized visibility, broken sign-in and silent duplication as blockers.

## Acceptance

- [ ] A fresh tester reaches #general from an invitation without coaching and can revoke a device. The group completes the week without data loss.
- [x] Verify acknowledged history, monotonic per-conversation order, unread convergence and resync after restart and blocked UDP. Demonstrate backup restoration to a separate database.
- [x] Account for every 011 checklist item and 019 blocker. Separate deferred media work and local-only Mac evidence from Linux release gates.
- [x] Record the release decision and unresolved license choice before any public distribution. The spec authorizes planning and verification only.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).

## Qualification resources

- [Operator runbook](OPERATOR.md)
- [Invited tester guide](TESTER.md)
- [Seven-day trial protocol](TRIAL.md)
- [Candidate validation and release decision](VALIDATION.md)
- [Linux memory investigation and platform test candidates](MEMORY.md)
