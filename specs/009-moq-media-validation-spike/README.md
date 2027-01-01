---
status: completed Mac and Fedora phases; decision accepted
created: 2026-12-19
priority: medium
tags:
- phase-1
- media
- spike
parent: '001'
---

# moq.dev Media Validation Spike

> **Status**: Mac and Fedora phases executed; moq.dev selected (2027-01-01) · **Priority**: medium · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/) · Non-blocking · Paul approved the proposed design and bounded spike scope on 2026-12-31 (Fedora proofs after code-complete, mobile desk research only)

## Overview

The [accepted Decision 022 amendment](../../docs/decisions.md#decision-022-amendment-accepted-2027-01-01) selects moq.dev for first-pass voice/video following the text-chat release, capped at 1080p30. LiveKit will be reconsidered at mobile support or earlier if AGC or 1080p30 gates fail. The spike evidence is isolated under `experiments/`. The remaining validation obligations carry forward into media implementation.

## Design

See the [proposed design](./DESIGN.md) for thresholds, timeboxes, host limits and the fallback decision procedure. Paul approved implementation within the documented spike caps and stopping rule. Any fallback comparison requires separate authorization.

Validation gates from [docs/technology.md](../../docs/technology.md), in priority order:

1. Voice between two browser clients through an embedded or local relay.
2. Native Rust client in Tauri on Linux publishing and subscribing audio.
3. Screen share at 1080p60 on Wayland (PipeWire capture), hardware encoding where available.
4. Game audio capture on Wayland.
5. Mobile feasibility (desk research only).

## Plan

See the [final rollup and accepted decision](./VALIDATION.md#fedora-phase-rollup--decision) for the evidence and remaining engineering gates.

1. [x] **S1 (S)** — Pin the stack and establish a standalone relay baseline — **PASS** (baseline).
2. [x] **S2 (M)** — Run browser voice, loss and UDP-blocked fallback (gate 1) — **G1 PASS** (synthetic).
3. [x] **S3 (M)** — Exercise native Rust/Tauri voice; qualify on Fedora or record blockers (gate 2) — **G2 FAIL** (AGC); Fedora OS routing and GUI PASS; acoustic BLOCKED.
4. [x] **S4 (L)** — Validate screen/video; separate synthetic and Wayland results (gate 3) — **G3 FAIL** at 60 fps; Fedora capture/revoke PASS, partial 30 fps evidence.
5. [x] **S5 (M)** — Validate game-audio source isolation and A/V sync on Wayland (gate 4) — **G4 BLOCKED** (combined A/V); Fedora PipeWire capture/isolation/lifecycle and synthetic transport PASS.
6. [x] **S6 (S)** — Research iOS/Android feasibility (gate 5) — **G5 BLOCKED** (Android native); other feasibility rows documented.
7. [x] **S7 (M)** — Test adaptation, embedded/Docker relay, policy/isolation and ~50-participant load with chat — **FAIL + BLOCKED** coverage; scoped authorization and bounded host controls PASS.
8. [x] **S8 (S)** — Record evidence and the recommendation in `VALIDATION.md` — Historical verdict and proposed LiveKit comparison recorded.
9. [x] **Fedora F1–F6** — Execute reference phase and record final rollup; Paul accepted moq.dev with first-pass 30 fps cap.

## Exit criteria

- [x] Each gate and required cross-check recorded as pass, fail or blocked, with environment, reproducible evidence, and any missing target proof called out.
- [x] Written recommendation: proceed with moq.dev, evaluate the LiveKit fallback, or defer pending named evidence. Accepted amendment recorded separately in Decision 022 on 2027-01-01.
- [x] Fedora reference phase executed and remaining failed/blocked cells and first-pass engineering gates recorded.
- [x] Final selection and cleanup recorded.
