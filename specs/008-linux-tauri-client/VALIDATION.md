# Spec 008 validation

## S1–S3 scope

Verified on 2026-12-31 on macOS arm64, Rust 1.100.1, Node.js 26.15.1 and npm 11.21.3. The baseline is `9b08268` (S1–S2) with the S3 working-tree changes.

| Slice | Evidence |
| --- | --- |
| S1 — CoreBridge | Production WASM/SolidJS build and both existing browser regression harnesses passed. A separate Chromium mock WebSocket probe verified that manual reconnect fetches a fresh connect ticket and uses it in a new hello. |
| S2 — Tauri controller | The standalone desktop test suite passed headlessly. Tests cover chat command dispatch, coalesced views, native HTTP headers and origin constraints, URL normalization, XDG config round-trip and permissions, and unavailable-keyring selection with isolated ephemeral storage. The root workspace check passed with the desktop package excluded. |
| S3 — Onboarding and auth | Controller tests passed for known-field login/registration request bodies, token extraction and storage in an ephemeral store, token-free success metadata, and missing-token/error responses leaving the store empty. The XDG test covers clearing the persisted instance. A one-off Chromium probe using mocked Tauri IPC passed for onboarding, health-check failure feedback, Change instance, invalid credentials, pasted invite URL registration, manual reconnect dispatch, session loss, subsequent login and sign out. |

## Verification gate

Commands run from the repository root unless otherwise stated.

| Command | Result |
| --- | --- |
| `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked` | Passed, 10 unit tests, 0 failures, 0 ignored; binary and doc-tests had 0 tests. |
| `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings` | Passed after correcting an initial Clippy warning in auth error mapping. |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | Passed. |
| `cargo check --workspace --locked` | Passed. |
| `cargo fmt --all --check` | Passed. |
| `npm --prefix web run build` | Passed, including locked release WASM build, TypeScript check and Vite production build. |
| `node web/tests/spec007-read-browser.mjs` | Passed (unread indicators, viewport-gated reads, mobile short and tall replies, modal occlusion, debounce, immediate navigation flush and live remote read state). |
| `node web/tests/spec006-review-browser.mjs` | Passed (scoped Edit/Roles, tombstone rendering and snapshot creator Archive). |
| `git diff --check` | Passed. |

The browser harnesses and one-off probes ran against Vite preview at `http://127.0.0.1:4173` using Chromium. Preview was started from `web/` with `npm --prefix web exec -- vite preview --host 127.0.0.1 --port 4173 --strictPort` and stopped after verification.

## Remaining validation limits

The controller tests use an ephemeral token store and a fake unavailable keyring. The real Linux Secret Service daemon, real native login/registration against a running HTTPS instance, and native WebTransport/WSS reconnection over changing networks were not exercised here. The existing native realtime transport requires HTTPS, including when debug loopback HTTP is permitted for health checks and auth.

The Tauri GUI, AppImage launch, Fedora Wayland/X11 behavior and resource measurements remain unverified on this macOS arm64 host. S4 packaging and metrics are outside this slice.

## S4 — AppImage configuration, documentation and CI

Verified on 2026-12-31 on macOS arm64, Rust 1.100.1, Node.js 26.15.1 and npm 11.21.3, based on S1–S3 at `2d60ac9`.

- Added `desktop/README.md` with build prerequisites, installation, instance onboarding, keyring behavior, Docker builds, display backend selection and troubleshooting.
- Added `desktop/scripts/build-appimage-docker.sh` to package the prebuilt shared frontend in a Linux container using a container-local target directory and copy the output to `desktop/dist/`.
- Added `.github/workflows/desktop-appimage.yml` for manual and `v*` tag-triggered Linux x86-64 builds, workflow artifacts and tag release assets. The workflow installs the WASM target and matching `wasm-bindgen-cli` for the shared frontend build.
- Inspected `desktop/src-tauri/tauri.conf.json`. `productName` and `identifier` are set, bundling is active with `appimage` as its sole target, `frontendDist` resolves to the built `web/dist`, and `icons/icon.png` exists as a 512×512 RGBA PNG. Tauri's bundler supports PNG icons and version fallback to Cargo.toml, and the Docker build confirmed successful bundling with this configuration.
- The build commands run Tauri from `desktop/`, where it discovers `src-tauri/tauri.conf.json` and the standalone manifest. Tauri v2 has no `--manifest-path` CLI option. Cargo's `--locked` is passed after `--` to the build runner.

Commands run from the repository root:

| Command | Result |
| --- | --- |
| `bash -n desktop/scripts/build-appimage-docker.sh` | Passed, exit 0. |
| `python3 -c 'import yaml; yaml.safe_load(open(".github/workflows/desktop-appimage.yml")); print("Workflow YAML parsed successfully")'` | Passed, PyYAML 6.0.4, exit 0. |
| `cargo check --manifest-path desktop/src-tauri/Cargo.toml --locked` | Passed, exit 0. |
| `npm --prefix web run build` | Passed, exit 0, including the locked WASM release build, TypeScript check and Vite production build (59 modules transformed). |
| `file desktop/src-tauri/icons/icon.png` | PNG image data, 512 × 512, 8-bit/color RGBA, non-interlaced. |
| `python3 -m json.tool desktop/src-tauri/tauri.conf.json` | Passed, exit 0. |
| `git status --short` / `git diff --stat` / `git diff --check` | Only the S4 files are changed or new. Whitespace check passed. |

### Docker AppImage build and launch smoke test

| Command | Result |
| --- | --- |
| `desktop/scripts/build-appimage-docker.sh` | Passed, exit 0. Used `rust:1.100.1-bookworm` on `linux/aarch64`, installed Tauri build dependencies via apt, ran `cargo install tauri-cli --version "^2" --locked` and `cargo tauri build --bundles appimage -- --locked`. |
| `file desktop/dist/roomchord_0.1.0_aarch64.AppImage` | ELF 64-bit LSB pie executable, ARM aarch64, stripped. |
| `apt-get install xvfb libwebkit2gtk-4.1-0` | Runtime dependencies installed in the same container image for the launch smoke test. |
| `timeout 25 xvfb-run -a ./desktop/dist/roomchord_0.1.0_aarch64.AppImage` | With `APPIMAGE_EXTRACT_AND_RUN=1` and `WEBKIT_DISABLE_DMABUF_RENDERER=1`, exited 124. The app launched headlessly and was still running at timeout, with no crash output. |

Artifact `desktop/dist/roomchord_0.1.0_aarch64.AppImage` is 94.67 MiB per the bundler (95M on disk). SHA-256: `6ac95ddae03c904a3516880227c65bd0a4e75d79fcd08be445f55119e0420e45`.

Earlier launch attempts failed only because the base container image lacked `libwayland-client`, `libEGL` and `libasound`. Installing the runtime package resolved these missing libraries, which a real Fedora system provides.

### Pending / not exercised on this host

- Fedora Wayland AppImage launch, input, clipboard and window resizing (default backend or `GDK_BACKEND=wayland`).
- Fedora X11 AppImage launch, input, clipboard and window resizing (`GDK_BACKEND=x11`).
- Fedora Wayland cold-start time to login/chat ready, idle RSS for the main and WebKitGTK processes, and idle CPU % have yet to be measured. Record measured results in `docs/roadmap.md` when available.
- Real Linux Secret Service daemon (GNOME Keyring/KWallet), including token persistence, logout/revocation cleanup and the unavailable-daemon ephemeral fallback.
- Linux x86_64 AppImage build via the GitHub Actions Ubuntu workflow, which has yet to run.
- End-to-end desktop flows against a live server from the GUI.
