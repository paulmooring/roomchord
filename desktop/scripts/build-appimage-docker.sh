#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
image="${SQUELCH_RUST_IMAGE:-rust:1.101.0-bookworm}"
platform="${SQUELCH_LINUX_PLATFORM:-}"
platform_args=()
if [[ -n "$platform" ]]; then
  case "$platform" in
    linux/amd64|linux/arm64) platform_args=(--platform "$platform") ;;
    *) echo "Unsupported AppImage platform: $platform" >&2; exit 1 ;;
  esac
fi
candidate_commit="$(git -C "$repo_root" rev-parse HEAD)"
candidate_dirty="$(git -C "$repo_root" status --porcelain --untracked-files=no)"
if [[ -n "$candidate_dirty" ]]; then candidate_dirty=yes; else candidate_dirty=no; fi

if [[ ! -f "$repo_root/web/dist/index.html" ]]; then
  echo 'Missing web/dist/index.html. Build the frontend on the host first:' >&2
  echo '  npm --prefix web run build' >&2
  exit 1
fi

mkdir -p "$repo_root/desktop/dist"
echo "Building Linux AppImage using $image"
docker run --rm ${platform_args[@]+"${platform_args[@]}"} \
  --mount "type=bind,source=$repo_root,target=/work" \
  --workdir /work \
  --env CARGO_TARGET_DIR=/tmp/squelch-target \
  --env APPIMAGE_EXTRACT_AND_RUN=1 \
  --env SQUELCH_CANDIDATE_COMMIT="$candidate_commit" \
  --env SQUELCH_CANDIDATE_DIRTY="$candidate_dirty" \
  --env SQUELCH_BUILD_IMAGE="$image" \
  "$image" bash -euo pipefail -c '
    echo "Installing Linux build dependencies"
    apt-get update
    apt-get install -y --no-install-recommends \
      build-essential pkg-config curl wget file ca-certificates \
      libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
      librsvg2-dev libssl-dev libdbus-1-dev libxdo-dev patchelf

    if ! command -v cargo-tauri >/dev/null || [[ "$(cargo tauri --version)" != "tauri-cli 2.13.1" ]]; then
      echo "Installing pinned Tauri CLI 2.13.1"
      cargo install tauri-cli --version 2.13.1 --locked
    fi

    echo "Bundling AppImage"
    cd /work/desktop
    cargo tauri build --bundles appimage -- --locked

    echo "Copying AppImage to desktop/dist/"
    for artifact in "$CARGO_TARGET_DIR"/release/bundle/appimage/*.AppImage; do
      name="$(basename "$artifact")"
      cp "$artifact" /work/desktop/dist/
      (
        cd /work/desktop/dist
        sha256sum "$name" > "$name.sha256"
        {
          printf "candidate_commit=%s\n" "$SQUELCH_CANDIDATE_COMMIT"
          printf "tracked_worktree_dirty=%s\n" "$SQUELCH_CANDIDATE_DIRTY"
          printf "build_image=%s\n" "$SQUELCH_BUILD_IMAGE"
          printf "architecture=%s\n" "$(uname -m)"
          rustc --version
          cargo tauri --version
          file "$name"
        } > "$name.build-info.txt"
      )
    done
  '
echo "AppImage available in $repo_root/desktop/dist/"
