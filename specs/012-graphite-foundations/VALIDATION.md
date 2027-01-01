# Frontend compatibility record

## 2027-01-01 · Isolated Solid 2 probe

Baseline a6394ce, Apple Silicon macOS, Node 26.15.1, npm 11.21.3. The repository pins Node 26.14.0 and npm 12.2.3. Repeat under those pins when adopting packages. Copied web/package.json, package-lock.json and tsconfig.json into a disposable directory and used its Vite plugin configuration with relative asset paths. Retained solid-js and @solidjs/web 2.0.4, @solidjs/vite-plugin 3.0.1, Vite 8.4.1, TypeScript 7.0.2 and Playwright 1.66.1. The experiment changed no application dependencies.

### Recommendations for implementation

| Candidate | Observation | Proposed use |
| --- | --- | --- |
| CSS Modules and custom properties | Strict tsc and production build passed. Computed color rgb(22, 238, 152) on all four targets. | Shared global tokens and component styles. Native layout, reduced-motion CSS and an isolated component gallery. |
| @kobalte/core 2.2.0 | Both peers ^2.0.0 resolved to the workspace versions. Dialog portal opened with title, description and close control. | Evaluate per primitive. Dialog passed this smoke test. Menus, popovers and nested dialogs need separate tests. |
| lucide-solid 1.98.0 | Published peer solid-js ^1.4.7 excludes the pin. | Skip the wrapper. |
| lucide 1.98.0 | Named Send import rendered an SVG. Prepending it beside Solid-owned reactive text left the displayed count at 0 in both Playwright engines. A dedicated empty span beside a separate counter span fixed it. | Use a local icon component with an isolated mount or reviewed local SVGs. Check bundle and notices. |
| @fontsource/inter and @fontsource/ibm-plex-mono 6.0.2 | Latin 400 WOFF2 files loaded locally, 23.23 and 14.67 kB in Vite output. | Optional. Compare metrics with the Graphite system fonts before adoption. Additional weights and glyph coverage remain open. |
| @tanstack/solid-virtual 3.14.7 | Published peer solid-js ^1.3.0 excludes 2.0.4. | Keep bounded history and anchored pagination. Profile in 019. |
| @solidjs/testing-library 0.8.10 | Install succeeded but Vitest failed resolving solid-js/web, absent in Solid 2. | Exclude this version. Avoid compatibility aliases. |
| Vitest 5.1.2 + jsdom 31.3.0 | Direct @solidjs/web rendering and a store mutation both passed. An immediate signal read without flush returned the old value. | Use explicit flush and dispose for component tests. Keep real focus and geometry checks in Playwright. |

### Reproduction

Copy the three files above to a temporary project. Use the same solid() plugin with base set to ./ and no proxy. Inspect peers with npm view PACKAGE@VERSION peerDependencies. Install the positive candidates with npm install --ignore-scripts --save-exact and the versions above. Import both Fontsource latin-400.css files. Use a CSS module for Inter on the trigger, IBM Plex Mono on the title and a root custom property for the green color. Use the desktop CSP from desktop/src-tauri/tauri.conf.json as a meta policy and an external module script.

```tsx
import { render } from "@solidjs/web"
import { createSignal } from "solid-js"
import * as Dialog from "@kobalte/core/dialog"
import { createElement, Send } from "lucide"
import "@fontsource/inter/latin-400.css"
import "@fontsource/ibm-plex-mono/latin-400.css"
import styles from "./app.module.css"

function Probe() {
  const [count, setCount] = createSignal(0)
  return <>
    <button id="count" onClick={() => setCount(count() + 1)}>
      <span id="glyph"></span><span>{count()}</span>
    </button>
    <Dialog.Root>
      <Dialog.Trigger class={styles.open}>Invite</Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Content>
          <Dialog.Title class={styles.title}>Members</Dialog.Title>
          <Dialog.Description>Workshop</Dialog.Description>
          <Dialog.CloseButton>Close</Dialog.CloseButton>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  </>
}
render(Probe, document.querySelector("main")!)
document.querySelector("#glyph")!.prepend(createElement(Send))
```

Run tsc --noEmit and vite build. Serve dist on loopback. Click the counter, open Invite, inspect dialog content, SVG, computed color and document.fonts after loading. The compiled sample was 95.25 kB JS (35.01 kB gzip) including the runtime and 1.17 kB CSS. This is a whole fixture measurement.

| Runtime | Result |
| --- | --- |
| Playwright Chromium 161.0.8219.4 and WebKit 27.2 | Count 1, SVG present, two fonts loaded, color correct. Focus trigger, press Enter, wait for Close focus, Escape, verify dialog removed and focus restored to Invite. Both passed. |
| Linux WebKitGTK 2.50.6 | Disposable rust:1.100.1-bookworm container with GTK3, gir1.2-webkit2-4.1, python3-gi and Xvfb. WebKit2.WebView loaded loopback sample. Scripted clicks produced count 1, Members/Workshop/Close, SVG, both fonts and correct color. Container used software rendering with WebKit process sandbox disabled for this isolated test. Preserve production sandbox settings. |
| macOS WKWebView | Swift AppKit host loading the same build. First load passed. One immediate didFinish replay produced 0 and no dialog. Delaying interaction one second yielded 1, dialog content, SVG, both fonts and correct color. Wait for an interactive control in native tests. Investigate startup timing before rollout. |

For the component checks use Vitest’s jsdom environment, render a signal-backed button with @solidjs/web, flush after render and click, assert text 1 and dispose. Separately mutate createStore({open:false}) via its draft setter, flush and assert open. To reproduce the incompatible adapter, import render from @solidjs/testing-library and run a one-button test.

These are isolated engine and package checks. Native keyboard, accessibility APIs, installed Tauri assets, IPC, hot reload, Fedora Wayland, signing and packaged performance still need the integration passes. Package selection remains proposed pending those checks.

## Review package smoke test

The checked-in docs/design/graphite/Squelch.html opened from disk in Playwright Chromium and WebKit. In each engine, opening Prototype → Channel + thread displayed Cold start tests, the archive action and the reply composer with no page errors.

## 2027-01-01 · Graphite implementation

Baseline cc9c46a, local macOS arm64, Node 26.15.1 and npm 11.21.3. The same existing locked dependency graph builds both before and after the change. Native dialog was selected for this first two-action confirmation because the app already uses native dialog for its editors. WebKit requires explicit Tab cycling for the two modal controls in the tested setup. No new library installation or dependency lockfile change was needed.

The foundation adds local CSS tokens and module-scoped primitives, system typography, a local wordmark/mark and static waveform, and the reviewed icon exports at their existing Linux and macOS bundle paths. The message-delete confirmation remains scoped to the row, conversation and session generation. Permission changes remove it and cancel and Escape restore focus. Repeated activation is blocked while submission is pending. Other actions still use their existing handlers.

| Check | Result |
| --- | --- |
| npm --prefix web run build (locked Rust WASM, TypeScript, Vite) | Passed. Main JS 98.25 → 102.89 kB (gzip 33.38 → 35.24 kB); main CSS 6.19 → 8.10 kB (gzip 1.94 → 2.46 kB). Waveform 16.05 kB (gzip 5.88 kB). WASM and its JS loader unchanged. The output lists only entry HTML, compiled JS/CSS, local waveform and WASM files. |
| spec012-graphite-browser.mjs | Chromium production build with mocked server protocol. Cancel, Escape, focus restoration and exact delete command passed. |
| spec012-graphite-native.mjs | Playwright WebKit with mock Tauri bootstrap, event subscription and IPC. Permission loss and generation/account change dismissed the confirmation without dispatch. Explicit Tab cycle, busy disable, repeated activation and exact payload passed. Desktop CSP response header applied. Wordmark loaded and no external requests observed. |
| spec006-review-browser.mjs, spec007-read-browser.mjs | Passed, including existing role controls, archived thread, unread and modal occlusion checks. |
| cargo check --manifest-path desktop/src-tauri/Cargo.toml --locked | Passed with the updated icon assets. |
| Desktop icon files | 32×32 PNG dimension confirmed with sips. ICNS recognized as a macOS icon (249693 bytes). Source exports copied directly from the reviewed design. |

Run the web build from the repository root, start Vite preview from web/ on 127.0.0.1:4173, then run the four browser scripts above with node from the repository root.

The tests exercise the production frontend with synthetic state and do not require test controls inside the build. Actual installed native apps, desktop launcher appearance on both operating systems, enlarged-text and assistive-technology checks, and live server authorization during deletion remain unverified in this implementation run. Retain these validation items in Spec 012 and the later integration passes. The compatibility probe above remains separate from the production UI evidence.

## 2027-01-01 · Foundation acceptance and package checks

Same cc9c46a baseline, macOS 27.3.1 (26C91) arm64, Linux ARM64 Docker Debian bookworm runtime and Xvfb. Node 26.15.1 and npm 11.21.3. No dependencies changed. The final stylesheet permits the header to wrap and breaks arbitrarily long connection errors.

| Check | Observation |
| --- | --- |
| Final production build and existing browser regression scripts | Passed. JS 102.89 kB (35.24 kB gzip), CSS 8.15 kB (2.47 kB gzip); other assets unchanged from the implementation entry above. |
| Expanded spec012-graphite-native.mjs | Passed at 800 × 600. A long unbroken connection error wraps and the reconnect SVG stays mounted. With a 30 px root font (twice normal), the dialog remains within the viewport with no horizontal content overflow and normal text contrast at least 4.5:1. Reduced-motion preference, disabled action, busy submission, Tab focus, Escape/cancel recovery (Chromium), permission changes, exact command and duplicate prevention tested using the two new scripts. |
| Live HTTPS server, browser | Disposable PostgreSQL 15 cluster, current server built from the working tree, real HTTPS on local Tailscale interface, Chromium with QUIC and HTTP/2 disabled to exercise WSS. Owner signed in, sent a message, canceled confirmation, deleted it, and saw the tombstone after reload. A second account accepted an invitation and was approved. As User it had no delete action on the owner's message. Promotion to Mod exposed the action; demotion while its confirmation was open dismissed it without deleting the target, which remained after reload. |
| Linux AppImage | Project Docker script passed for aarch64; Squelch_0.1.0_aarch64.AppImage 94.73 MiB. SHA-256 e4634f975c60b47720913d29daa624b530fd020fb51644c2103c7dc9d7357906. Extracted and ran AppRun in a separate runtime container under Xvfb and a temporary session D-Bus with isolated config. WebKit used software rendering and process sandbox disabled inside the disposable test container only. 1100 × 800 Squelch window appeared. Packaged .DirIcon is a 512 × 512 RGBA PNG with SHA-256 5b4cce1801c5506eeb6b61126f9bb325091875713712026456e6515d6cac3e93, identical to the reviewed Linux icon. Inspected the 32 px source visually. |
| Linux packaged authenticated confirmation | AT-SPI exposed the native web document, onboarding inputs, account controls, Squelch image, channel navigator, message history and actions. Entered disposable instance URL and account, reached #general through real Tauri IPC and HTTPS. Selected an existing message authored by the test owner. AT-SPI exposed the named Delete this message? dialog with Cancel and Delete buttons. Canceled, reopened and confirmed. SQL verification found zero rows with the deleted body and the second tombstone. Earlier attempts to automate the composer did not produce a new native message; the confirmation test deliberately used an existing message. Native composer interaction receives its own validation in 015. |
| macOS local unsigned app | Built using cargo tauri build --debug --config src-tauri/tauri.macos.conf.json --bundles app --no-sign -- --locked. Copied the bundle to a temporary installation and opened it, then repeated with the final build. The final executable survived an eight-second direct launch and was stopped deliberately. Info.plist reports Squelch, gg.pwm.squelch and icon.icns. The packaged ICNS matches the source bytes. NSWorkspace returned the installed application's icon, which was rendered and visually inspected at 32 points. |

The native Linux and live-browser checks used the same disposable server with test accounts. The database and server were stopped and temporary TLS key and certificate removed. The app used isolated container configuration. No release assets or credentials are tracked.

The foundation acceptance list is satisfied by the targeted browser, native-boundary and Linux package tests. Native macOS interactive deletion and VoiceOver were blocked by the host: the computer-use helper could not start, System Events denied Apple events (-1743), and AXIsProcessTrusted returned false. Mac login, native keyboard/focus and assistive-technology testing, interactive Finder/Dock and Wayland/x86-64 installation qualification remain part of 019/020. There was no system accessibility permission change, production CSP relaxation, or package signing change. This is a Graphite foundation qualification, with broader platform release qualification tracked in those specs.
