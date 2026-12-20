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

> **Status**: planned · **Priority**: medium · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/) · Non-blocking

## Overview

Decision 022 accepts moq.dev for media conditional on validation, with LiveKit as fallback. Media is the largest unvalidated risk. It is not in the Phase 1 release, but validating it in parallel lets the next phase start from evidence. Work stays isolated under `experiments/`, not production code.

## Design

Validation gates from [docs/technology.md](../../docs/technology.md), in priority order:

1. Voice between two browser clients through an embedded or local relay.
2. Native Rust client in Tauri on Linux publishing and subscribing audio.
3. Screen share at 1080p60 on Wayland (PipeWire capture), hardware encoding where available.
4. Game audio capture on Wayland.
5. Mobile feasibility (desk research or minimal prototype).

## Plan

- [ ] Prototype gates 1–2
- [ ] Prototype gates 3–4
- [ ] Assess gate 5
- [ ] Record results in the docs/roadmap.md validation log; propose an amendment to decision 022 if needed

## Exit criteria

- [ ] Each gate recorded as pass, fail or blocked, with environment and measurements
- [ ] Written recommendation: proceed with moq.dev or fall back to LiveKit
