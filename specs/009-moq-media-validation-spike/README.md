---
status: planned
created: 2026-12-19
priority: medium
tags:
- phase-1
- media
- spike
parent: '001'
---

# moq.dev Media Validation Spike

> **Status**: planned · **Priority**: medium · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/) · Non-blocking · Paul approved the proposed design and bounded spike scope on 2026-12-31 (Fedora proofs after code-complete, mobile desk research only)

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

1. **S1 (S)** — Pin the stack and establish a standalone relay baseline.
2. **S2 (M)** — Run browser voice, loss and UDP-blocked fallback (gate 1).
3. **S3 (M)** — Exercise native Rust/Tauri voice; qualify on Fedora or record blockers (gate 2).
4. **S4 (L)** — Validate screen/video; separate synthetic and Wayland results (gate 3).
5. **S5 (M)** — Validate game-audio source isolation and A/V sync on Wayland (gate 4).
6. **S6 (S)** — Research iOS/Android feasibility (gate 5).
7. **S7 (M)** — Test adaptation, embedded/Docker relay, policy/isolation and ~50-participant load with chat.
8. **S8 (S)** — Record evidence and the recommendation in `VALIDATION.md`.

## Exit criteria

- [ ] Each gate and required cross-check recorded as pass, fail or blocked, with environment, reproducible evidence, and any missing target proof called out.
- [ ] Written recommendation: proceed with moq.dev, evaluate the LiveKit fallback, or defer pending named evidence. Propose any decision amendment separately.
