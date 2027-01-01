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
