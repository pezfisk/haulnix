#!/usr/bin/env bash
#
# Build and install the Flatpak locally. The manifest is maintained outside
# this directory because Flathub requires it to be authored by the project
# maintainer (see flatpak/README.md).
#
# Usage: scripts/build-flatpak.sh [MANIFEST]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${1:-$ROOT/flatpak/dev.invrs.haulnix.yml}"
SOURCES="$ROOT/flatpak/cargo-sources.json"

if ! command -v flatpak-builder >/dev/null; then
    echo "error: flatpak-builder is required (try: nix shell nixpkgs#flatpak-builder)" >&2
    exit 1
fi
if [ ! -f "$MANIFEST" ]; then
    echo "error: manifest not found: $MANIFEST" >&2
    exit 1
fi
if [ ! -f "$SOURCES" ]; then
    echo "error: $SOURCES is missing; regenerate it (see flatpak/README.md)" >&2
    exit 1
fi

exec flatpak-builder --user --install --force-clean --disable-rofiles-fuse \
    "$ROOT/flatpak/build-dir" "$MANIFEST"
