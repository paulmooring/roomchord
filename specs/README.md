# Specs

This directory contains [LeanSpec](https://leanspec.dev) specifications for Squelch. Specs track planned implementation work; [docs/decisions.md](../docs/decisions.md) remains authoritative for accepted decisions.

## Desktop alpha

[Implementation sequence and dependencies for 012–020](011-desktop-alpha-experience/#implementation-sequence) · [Graphite design handoff](../docs/design/graphite/Graphite-review.md) · [Library checks](012-graphite-foundations/VALIDATION.md)

## Follow-up UI and messaging

[021 UI/UX refinement](021-ui-ux-refinement/) · [022 Rich messaging](022-rich-messaging/)

## Quick Start

```bash
lean-spec create my-feature   # new spec
lean-spec list                # list specs
lean-spec board               # board view
lean-spec validate            # validate specs
```

## Structure

Each spec lives in a numbered directory with a `README.md` file, e.g. `001-phase-1-first-usable-release/README.md`.

## Spec Status Values

- `planned` - Not yet started
- `in-progress` - Currently being worked on
- `complete` - Finished
- `archived` - No longer relevant
