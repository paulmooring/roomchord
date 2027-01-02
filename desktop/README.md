# Squelch Linux desktop client

Phase 1 prepares the desktop client as an AppImage. Public distribution is gated by [Spec 020](../specs/020-desktop-alpha-qualification/). Choose the AppImage for your Linux CPU architecture (the GitHub workflow builds x86-64). Flatpak and distribution-specific packages are deferred.

## Run the AppImage

In the directory containing the downloaded file, substitute its actual filename if needed:

```sh
chmod +x Squelch_*.AppImage
./Squelch_*.AppImage
```

Run in your normal graphical session. Fedora Wayland is the primary target, and GTK selects the display backend by default. To explicitly exercise Wayland or X11 (including XWayland in a Wayland session):

```sh
GDK_BACKEND=wayland ./Squelch_*.AppImage
GDK_BACKEND=x11 ./Squelch_*.AppImage
```

## Connect to an instance

On first launch, enter your instance's HTTPS URL, such as `https://chat.example.com`, or paste a complete invitation link. For an invitation link, confirm the displayed instance origin before the client checks `/health`. The client saves the origin and presents sign-in or registration using an invitation or signup code. A raw invitation token requires a configured instance. The URL is stored in `$XDG_CONFIG_HOME/squelch/config.json` (default `~/.config/squelch/config.json`). Subsequent launches resume the session if the stored token is valid. Use **Change instance** to clear the local session and select a different instance. **Sign out** attempts to revoke the server session and remove the saved credential. If the network or keyring is unavailable, the app reports which cleanup could be confirmed. The reconnect action retries WebTransport immediately after a network change.

Session tokens are kept in the OS keyring through Secret Service on the session D-Bus. Make sure GNOME Keyring or a Secret Service-enabled KWallet is running and unlocked. If Secret Service is unavailable, the app displays a warning and falls back to an ephemeral session held only in memory. You will need to sign in again after restarting the app. Tokens are never saved in plaintext configuration files.

## Pre-alpha name change

Squelch replaces the Roomchord development identity. Install the rebuilt app, re-enter the instance URL and sign in. The config and OS keyring service now use `squelch`; prior entries remain under the old identity. Sign out of the previous app first if available, or revoke the old device session through account management. Rebuild the server and clients together because the client-kind HTTP header changed to `X-Squelch-Client`. Existing server accounts and messages use the same database. The browser session cookie name remains stable.

## Build on Linux

Install the Linux development libraries and build tools.

Fedora:

```sh
sudo dnf install webkit2gtk4.1-devel gtk3-devel libappindicator-gtk3 \
  librsvg2-devel openssl-devel dbus-devel libxdo-devel gcc gcc-c++ make pkgconf-pkg-config \
  curl wget file patchelf
```

Debian 12 / Ubuntu 24.04:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev \
  libayatana-appindicator3-dev librsvg2-dev libssl-dev libdbus-1-dev libxdo-dev \
  build-essential pkg-config curl wget file patchelf
```

Install Rust via Rustup (the repository pins Rust and the WASM target in `rust-toolchain.toml`) and Node.js with npm (see `.node-version`, and the npm version in web/package.json). From the repository root, install the build CLIs and frontend dependencies:

```sh
cargo install wasm-bindgen-cli --version 0.2.132 --locked
cargo install tauri-cli --version 2.13.1 --locked
npm ci --prefix web
```

Build the shared frontend, then package the desktop app from `desktop/` so Tauri finds `src-tauri/tauri.conf.json` and its Cargo manifest:

```sh
npm --prefix web run build && (cd desktop && cargo tauri build --bundles appimage -- --locked)
```

The output is under `desktop/src-tauri/target/release/bundle/appimage/` by default (or `$CARGO_TARGET_DIR/release/bundle/appimage/` if overridden). Use the run instructions above with that directory.

## Build using Docker

With Docker running, install the host frontend prerequisites and prebuild the frontend from the repository root:

```sh
npm ci --prefix web
npm --prefix web run build
desktop/scripts/build-appimage-docker.sh
```

The script builds inside `rust:1.101.0-bookworm` by default. Override the image with `SQUELCH_RUST_IMAGE` if needed. It installs the Linux build dependencies and Tauri CLI, uses a container-local Cargo target directory, and places the resulting AppImage in `desktop/dist/`. The build uses the container's native architecture (typically Linux aarch64 on Apple Silicon). Set `SQUELCH_LINUX_PLATFORM=linux/amd64` or `linux/arm64` to request a specific platform. Each artifact has a SHA-256 file and build record. Verify the checksum before installation.

The `Desktop AppImage candidate` GitHub Actions workflow can be dispatched manually to build and smoke-test an x86-64 candidate and record its checksum in the logs. Plaintext binary artifact upload is enabled only in private repositories. For private tester delivery from a public repository, the optional `tester_recipient` accepts one age-compatible SSH Ed25519 public key without its comment. The workflow encrypts the package, checksum and build metadata before uploading a short-lived ciphertext artifact. Keep the private identity locally and decrypt using `age -d -i /path/to/private-key -o candidate.tar squelch-candidate.tar.age`, then extract and verify the checksum. Public release publishing is gated by Spec 020.

## macOS (local unsigned build)

On Apple Silicon, install Xcode Command Line Tools (`xcode-select --install`), Rust via Rustup, Node.js/npm, and the build CLIs. From the repository root:

```sh
cargo install wasm-bindgen-cli --version 0.2.132 --locked
cargo install tauri-cli --version 2.13.1 --locked
npm ci --prefix web
npm --prefix web run build
(cd desktop && CI=true cargo tauri build --config src-tauri/tauri.macos.conf.json --bundles app,dmg --no-sign -- --locked)
```

The build uses the macOS overlay and the host architecture. `CI=true` skips Finder scripting during DMG creation. Find the app and DMG under `desktop/src-tauri/target/release/bundle/macos/` and `desktop/src-tauri/target/release/bundle/dmg/`. Copies of the local build are kept in the gitignored `desktop/dist/macos/` directory so Cargo target cleans do not remove them.

The macOS client stores its instance URL in `~/Library/Application Support/gg.pwm.squelch/config.json`, independent of `XDG_CONFIG_HOME`. Existing Linux-style development profiles are not read on macOS. Session tokens use the login Keychain.

Locally built artifacts normally have no quarantine attribute. If a trusted copy acquires quarantine when transferred, use Finder's right-click **Open** where available, or remove that attribute from the copied app with `xattr -d com.apple.quarantine Squelch.app`. Signing identity, Apple Developer Program enrollment, notarization and public release publishing are deferred. The configured minimum macOS version is 15.0, pending compatibility testing.

## Troubleshooting

- Missing WebKitGTK headers or `webkit2gtk-4.1` pkg-config errors: install the development packages above, then rerun the build. The 4.0 WebKitGTK headers are insufficient.
- AppImage fails to mount or reports a missing FUSE library: install your distribution's FUSE 2 compatibility package (`fuse-libs` on Fedora, `libfuse2` on Debian 12, `libfuse2t64` on Ubuntu 24.04). Alternatively, extract and run without FUSE using `APPIMAGE_EXTRACT_AND_RUN=1 ./Squelch_*.AppImage`.
- Login is not remembered: check that Secret Service is running in the current graphical session and that the keyring is unlocked.
- Display problems: try `GDK_BACKEND=x11` to isolate a Wayland-specific issue. Physical Fedora Wayland and X11 qualification remains pending; see the alpha validation records.
