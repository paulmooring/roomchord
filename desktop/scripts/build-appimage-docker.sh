#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
image="${ROOMCHORD_RUST_IMAGE:-rust:1.100.1-bookworm}"

if [[ ! -f "$repo_root/web/dist/index.html" ]]; then
  echo 'Missing web/dist/index.html. Build the frontend on the host first:' >&2
  echo '  npm --prefix web run build' >&2
  exit 1
fi

mkdir -p "$repo_root/desktop/dist"
echo "Building Linux AppImage using $image"
docker run --rm \
  --mount "type=bind,source=$repo_root,target=/work" \
  --workdir /work \
  --env CARGO_TARGET_DIR=/tmp/roomchord-target \
  --env APPIMAGE_EXTRACT_AND_RUN=1 \
  "$image" bash -euo pipefail -c '
    echo "Installing Linux build dependencies"
    apt-get update
    apt-get install -y --no-install-recommends \
      build-essential pkg-config curl wget file ca-certificates \
      libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
      librsvg2-dev libssl-dev libdbus-1-dev libxdo-dev patchelf

    if ! command -v cargo-tauri >/dev/null; then
      echo "Installing Tauri CLI v2"
      cargo install tauri-cli --version "^2" --locked
    fi

    echo "Bundling AppImage"
    cd /work/desktop
    cargo tauri build --bundles appimage -- --locked

    echo "Copying AppImage to desktop/dist/"
    cp "$CARGO_TARGET_DIR"/release/bundle/appimage/*.AppImage /work/desktop/dist/
  '
echo "AppImage available in $repo_root/desktop/dist/"
