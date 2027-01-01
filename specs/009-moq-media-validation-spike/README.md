---
status: completed Mac host spike; Fedora reference phase pending
created: 2026-12-19
priority: medium
tags:
- phase-1
- media
- spike
parent: '001'
---

# moq.dev Media Validation Spike

> **Status**: Mac host spike executed; Fedora reference phase pending · **Priority**: medium · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/) · Non-blocking · Paul approved the proposed design and bounded spike scope on 2026-12-31 (Fedora proofs after code-complete, mobile desk research only)

## Overview

Decision 022 accepts moq.dev for media conditional on validation, with LiveKit as fallback. Media is the largest unvalidated risk. It is not in the Phase 1 release, but validating it in parallel lets the next phase start from evidence. Work stays isolated under `experiments/`, not production code.

## Design

See the [proposed design](./DESIGN.md) for thresholds, timeboxes, host limits and the fallback decision procedure. Paul approved implementation within the documented spike caps and stopping rule. Any fallback comparison requires separate authorization.

Validation gates from [docs/technology.md](../../docs/technology.md), in priority order:

1. Voice between two browser clients through an embedded or local relay.
2. Native Rust client in Tauri on Linux publishing and subscribing audio.
3. Screen share at 1080p60 on Wayland (PipeWire capture), hardware encoding where available.
4. Game audio capture on Wayland.
5. Mobile feasibility (desk research only).

## Plan

See [VALIDATION.md](./VALIDATION.md#s8--verdict) for the evidence, gate rollup and proposed recommendation.

1. [x] **S1 (S)** — Pin the stack and establish a standalone relay baseline — **PASS** (baseline).
2. [x] **S2 (M)** — Run browser voice, loss and UDP-blocked fallback (gate 1) — **G1 PASS** (synthetic).
3. [x] **S3 (M)** — Exercise native Rust/Tauri voice; qualify on Fedora or record blockers (gate 2) — **G2 FAIL** (AGC); Fedora device/acoustic BLOCKED.
4. [x] **S4 (L)** — Validate screen/video; separate synthetic and Wayland results (gate 3) — **G3 BLOCKED** (Fedora); Mac digital FAIL.
5. [x] **S5 (M)** — Validate game-audio source isolation and A/V sync on Wayland (gate 4) — **G4 BLOCKED** (Fedora); synthetic PASS.
6. [x] **S6 (S)** — Research iOS/Android feasibility (gate 5) — **G5 BLOCKED** (Android native); other feasibility rows documented.
7. [x] **S7 (M)** — Test adaptation, embedded/Docker relay, policy/isolation and ~50-participant load with chat — **FAIL + BLOCKED** coverage; scoped authorization and bounded host controls PASS.
8. [x] **S8 (S)** — Record evidence and the recommendation in `VALIDATION.md` — Verdict recorded; proposed LiveKit comparison, Paul decides.

## Exit criteria

- [x] Each gate and required cross-check recorded as pass, fail or blocked, with environment, reproducible evidence, and any missing target proof called out.
- [x] Written recommendation: proceed with moq.dev, evaluate the LiveKit fallback, or defer pending named evidence. Propose any decision amendment separately.
