# Squelch brand reference

![Squelch brand board](squelch-brand-reference.jpeg)

The user supplied this final direction, "The Tight Gate." Use it as the visual source of truth for design exploration. Squelch is the launch name, with **Own your signal** as the proposed brand tagline shown in the reference.

The mirrored waveform mark, dark graphite/slate surfaces, high-energy signal green and geometric wordmark establish a technical and confident identity. Use the mark in the app, onboarding, and packaging, with the wordmark in brand-forward moments. Prefer a neutral readable interface font for ordinary UI text. Apply green selectively to active selection and primary actions, with independent semantic styles for warnings, errors and unread state. The board's light and monochrome marks are useful variants.

## Starter palette for Astra

These are proposed working values inspired by the reference, subject to visual and contrast testing. The supplied JPEG is illustrative, with gradients and compression.

| Role | Candidate |
| --- | --- |
| Window/background | #121518 |
| Sidebar | #191D21 |
| Raised surface | #22272D |
| Divider | #39434C |
| Primary text | #F2F5F7 |
| Secondary text | #A9B4BE |
| Signal green | #00EF89 |
| Text on green | #101A15 |
| Warning | #F2BC63 |
| Error | #FF8585 |

Use solid surfaces and restrained borders at everyday UI scale. Consider a practical sans (Inter or a local system sans) and a monospace for diagnostics. Exact font, licensing, type scale, contrast-tested palette, density and shape tokens are design deliverables.

## Asset work for the design pass

- Extract or redraw the approved waveform and wordmark as clean source assets, maintaining their geometry, proportions, spacing and two separated traces.
- Deliver scalable vector mark and wordmark, horizontal and stacked lockups, transparent and solid variants, dark/light and monochrome artwork.
- Export high-resolution 1024 px icon and required Tauri PNG/ICNS bundle sizes. Check desktop launcher and Dock at realistic small sizes. Prepare monochrome template tray artwork only if native tray functionality is subsequently implemented.
- Use the actual design-approved artwork for implementation. The JPEG here is a reference and the current Tauri icons are placeholders.
- Treat brand-board attributes such as low latency, voice and noise suppression as product direction. The text alpha should not make unvalidated performance claims or advertise unavailable voice capabilities.

Keep assets local and versioned. Avoid placing text over the brand mark or using the bright green for every interface element.

## Graphite design exports

The [review artwork](../design/graphite/Brand/) includes the [redrawn mark](../design/graphite/Brand/mark-signal.svg), wordmark, horizontal and stacked variants, [launcher source](../design/graphite/Brand/Squelch.svg), PNGs and macOS ICNS. These files accompany the [prototype](../design/graphite/Squelch.html). Review them at native sizes during [012](../../specs/012-graphite-foundations/) before replacing installed app assets.
