#!/usr/bin/env bash
#
# Build a portable TruckersMP Linux AppImage.
#
# Intended for a normal FHS distribution (Ubuntu 22.04 or similar), because the
# resulting binary should link against a reasonably old glibc. On NixOS use the
# Nix package or run this script inside a Ubuntu container / the GitHub
# workflow.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

BINARY="truckersmp-linux"
APP_NAME="TruckersMP-Linux"
VERSION="${VERSION:-0.1.0}"
DIST="$ROOT/dist"
TOOLS="$ROOT/.appimage-tools"
APPDIR="$ROOT/AppDir"
BUILD="$ROOT/.appimage-build"

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "error: $1 is required ($2)" >&2
        exit 1
    fi
}

need cargo "install Rust: https://rustup.rs"
need x86_64-w64-mingw32-gcc "install mingw-w64; it builds the Windows injector"
need pkg-config "install pkg-config"
need strip "install binutils"

mkdir -p "$DIST" "$TOOLS"
export APPIMAGE_EXTRACT_AND_RUN=1

# linuxdeploy is itself distributed as an AppImage.
LINUXDEPLOY="$TOOLS/linuxdeploy-x86_64.AppImage"
if [ ! -x "$LINUXDEPLOY" ]; then
    echo "Downloading linuxdeploy…"
    curl -fsSL -o "$LINUXDEPLOY" \
        https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
    chmod +x "$LINUXDEPLOY"
fi

if [ ! -f assets/truckersmp-linux.png ]; then
    need rsvg-convert "install librsvg2-bin (or provide assets/truckersmp-linux.png)"
    rsvg-convert -w 256 -h 256 assets/icon.svg -o assets/truckersmp-linux.png
fi

echo "Building $BINARY $VERSION…"
cargo build --release --locked
strip "target/release/$BINARY"

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cp assets/truckersmp-linux.png \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps/truckersmp-linux.png"
cp assets/truckersmp-linux.desktop "$APPDIR/"

echo "Running linuxdeploy…"
export LINUXDEPLOY_OUTPUT_VERSION="$VERSION"
export ARCH=x86_64

# Slint's winit backend loads these at runtime; linuxdeploy does not see them
# as NEEDED entries. Bundle them when the host has them.
LD_CONFIG="$(command -v ldconfig || echo /sbin/ldconfig)"
LIB_ARGS=()
for lib in libwayland-client.so.0 libxkbcommon.so.0 libxkbcommon-x11.so.0; do
    path="$("$LD_CONFIG" -p 2>/dev/null | awk -v name="$lib" '$1 == name { print $NF; exit }')"
    if [ -n "$path" ]; then
        LIB_ARGS+=(--library "$path")
    fi
done

rm -rf "$BUILD"
mkdir -p "$BUILD"
cd "$BUILD"
"$LINUXDEPLOY" \
    --appdir "$APPDIR" \
    --executable "$ROOT/target/release/$BINARY" \
    --desktop-file "$ROOT/assets/truckersmp-linux.desktop" \
    --icon-file "$ROOT/assets/truckersmp-linux.png" \
    "${LIB_ARGS[@]}" \
    --output appimage

OUTPUT="$(find "$BUILD" -maxdepth 1 -type f -name '*.AppImage' -print -quit)"
if [ -z "$OUTPUT" ]; then
    echo "error: linuxdeploy did not produce an AppImage" >&2
    exit 1
fi
cd "$ROOT"

mv "$OUTPUT" "$DIST/${APP_NAME}-x86_64.AppImage"
echo
echo "Created $DIST/${APP_NAME}-x86_64.AppImage"
echo
echo "Requirements on the target machine: Steam, a Proton installation, and"
echo "python3 (Proton's launcher script uses it). The AppImage does not bundle"
echo "Steam, Proton, the game, or GPU drivers."
