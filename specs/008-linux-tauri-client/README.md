---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- client
depends_on:
- '004'
parent: '001'
---

# Linux Tauri Client

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Decision 024 selects Tauri, and Linux is the primary platform. Phase 1 ships a packaged Linux desktop app using the shared SolidJS UI plus the native Rust client core and transport (validated in the 2026-12-06 experiment).

## Design (decisions to make)

- Workspace location for the Tauri app crate (roadmap open decision).
- Packaging format for Phase 1: AppImage, Flatpak or .deb/.rpm.
- Secure token storage via OS keyring (with 002).
- UI ↔ core boundary through Tauri commands/events; no duplicated business logic in TypeScript (decision 025).
- Runs on both Wayland and X11.

## Plan

- [ ] Tauri app crate wired to the native `chat-core` build
- [ ] Native transport from 004
- [ ] Packaging and install instructions
- [ ] Basic resource measurement (startup, idle CPU/memory)

## Test

- [ ] Installs and runs on Fedora (Wayland) from the package
- [ ] All Phase 1 flows work in the desktop app
- [ ] Idle resource use recorded in the validation log
