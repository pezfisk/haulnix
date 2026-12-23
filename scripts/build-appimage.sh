#!/usr/bin/env bash
#
# Build a portable Haulnix AppImage.
#
# For a portable artifact, build on Ubuntu 22.04 (or the GitHub workflow).
# The Nix dev shell `nix develop .#appimage` provides appimage-run and the other
# tools for a local build, but a Nix-built binary carries Nix link paths.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

BINARY="haulnix"
APP_NAME="Haulnix"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)}"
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
if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 && [ -z "${MINGW_CC:-}" ]; then
    echo "error: x86_64-w64-mingw32-gcc (or MINGW_CC) is required; it builds the Windows injector" >&2
    exit 1
fi
need pkg-config "install pkg-config"
need strip "install binutils"
need patchelf "install patchelf"

mkdir -p "$DIST" "$TOOLS"
export APPIMAGE_EXTRACT_AND_RUN=1

# linuxdeploy is shipped as an AppImage and bundles its appimage output plugin.
# An explicit LINUXDEPLOY override wins; otherwise fetch the pinned release
# below. Release builds should keep the URL and SHA-256 in sync; set both to
# each other, or override both, when updating the pin.
DEFAULT_LINUXDEPLOY_URL="https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage"
DEFAULT_LINUXDEPLOY_SHA256="c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"

LINUXDEPLOY="${LINUXDEPLOY:-}"
if [ -z "$LINUXDEPLOY" ]; then
    LINUXDEPLOY_APPIMAGE="$TOOLS/linuxdeploy-x86_64.AppImage"
    LINUXDEPLOY_URL="${LINUXDEPLOY_URL:-$DEFAULT_LINUXDEPLOY_URL}"
    if [ -z "${LINUXDEPLOY_SHA256:-}" ] \
        && [ "$LINUXDEPLOY_URL" = "$DEFAULT_LINUXDEPLOY_URL" ]; then
        LINUXDEPLOY_SHA256="$DEFAULT_LINUXDEPLOY_SHA256"
    fi
    LINUXDEPLOY_SHA256="${LINUXDEPLOY_SHA256:-}"
    if [ ! -x "$LINUXDEPLOY_APPIMAGE" ]; then
        need curl "install curl, or provide LINUXDEPLOY=/path/to/linuxdeploy"
        echo "Downloading linuxdeploy from $LINUXDEPLOY_URL…"
        curl -fsSL -o "$LINUXDEPLOY_APPIMAGE" "$LINUXDEPLOY_URL"
        chmod +x "$LINUXDEPLOY_APPIMAGE"
    fi
    if [ -n "$LINUXDEPLOY_SHA256" ]; then
        need sha256sum "install coreutils"
        if ! printf '%s  %s\n' "$LINUXDEPLOY_SHA256" "$LINUXDEPLOY_APPIMAGE" \
            | sha256sum -c -; then
            echo "error: linuxdeploy checksum mismatch; remove $LINUXDEPLOY_APPIMAGE and retry" >&2
            exit 1
        fi
    else
        echo "warning: LINUXDEPLOY_SHA256 is not set; $LINUXDEPLOY_APPIMAGE is not verified" >&2
    fi
    if command -v appimage-run >/dev/null 2>&1; then
        LINUXDEPLOY_WRAPPER="$TOOLS/linuxdeploy"
        rm -f "$LINUXDEPLOY_WRAPPER"
        cat > "$LINUXDEPLOY_WRAPPER" <<EOF
#!/bin/sh
exec appimage-run "$LINUXDEPLOY_APPIMAGE" "\$@"
EOF
        chmod +x "$LINUXDEPLOY_WRAPPER"
        LINUXDEPLOY="$LINUXDEPLOY_WRAPPER"
    else
        LINUXDEPLOY="$LINUXDEPLOY_APPIMAGE"
    fi
fi
if [ ! -x "$LINUXDEPLOY" ]; then
    echo "error: LINUXDEPLOY is not executable: $LINUXDEPLOY" >&2
    exit 1
fi

# Some environments cannot execute an AppImage at all: a container whose host
# registers AppImages in binfmt_misc with an interpreter path that is missing
# inside the container fails to exec them, as does a system without FUSE when
# APPIMAGE_EXTRACT_AND_RUN does not help. Unpack the AppImage instead and use
# the copies of linuxdeploy and its plugins inside it.
if ! "$LINUXDEPLOY" --version >/dev/null 2>&1; then
    EXTRACTED="$TOOLS/linuxdeploy-extracted"
    if [ ! -x "$EXTRACTED/usr/bin/linuxdeploy" ]; then
        echo "$LINUXDEPLOY cannot be executed here; extracting it…" >&2
        need unsquashfs "install squashfs-tools, or set LINUXDEPLOY to an extracted linuxdeploy"
        rm -rf "$EXTRACTED"
        # The squashfs image is appended after the runtime at an arbitrary
        # offset; probe every squashfs magic until one has a valid superblock.
        OFFSET=""
        while read -r candidate; do
            if unsquashfs -s -o "$candidate" "$LINUXDEPLOY" >/dev/null 2>&1; then
                OFFSET="$candidate"
                break
            fi
        done < <(grep -abo -m 64 'hsqs' "$LINUXDEPLOY" | cut -d: -f1)
        if [ -z "$OFFSET" ]; then
            echo "error: no squashfs image found in $LINUXDEPLOY" >&2
            exit 1
        fi
        unsquashfs -q -o "$OFFSET" -d "$EXTRACTED" "$LINUXDEPLOY" >/dev/null
    fi
    LINUXDEPLOY="$EXTRACTED/usr/bin/linuxdeploy"
    PATH="$EXTRACTED/usr/bin:$PATH"
    export PATH
fi

if [ ! -f assets/dev.invrs.haulnix.png ]; then
    need rsvg-convert "install librsvg2-bin (or provide assets/dev.invrs.haulnix.png)"
    rsvg-convert -w 256 -h 256 assets/dev.invrs.haulnix.svg -o assets/dev.invrs.haulnix.png
fi

echo "Building $BINARY $VERSION…"
cargo build --release --locked
strip "target/release/$BINARY"

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cp assets/dev.invrs.haulnix.png \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps/dev.invrs.haulnix.png"
cp assets/dev.invrs.haulnix.desktop "$APPDIR/"
mkdir -p "$APPDIR/usr/share/metainfo"
cp assets/dev.invrs.haulnix.metainfo.xml "$APPDIR/usr/share/metainfo/"
mkdir -p "$APPDIR/usr/share/doc/haulnix/fonts"
cp LICENSE THIRD_PARTY_NOTICES.md "$APPDIR/usr/share/doc/haulnix/"
cp assets/fonts/OFL-Inter.txt assets/fonts/OFL-JetBrainsMono.txt \
    assets/fonts/LICENSE-NerdFonts.txt \
    "$APPDIR/usr/share/doc/haulnix/fonts/"

echo "Running linuxdeploy…"
export LINUXDEPLOY_OUTPUT_VERSION="$VERSION"
export ARCH=x86_64
# Embed AppImage update information so tools like Gear Lever and
# AppImageUpdate detect the release feed and can update the AppImage.
# Override APPIMAGE_UPDATE_INFO to point at a fork or mirror.
APPIMAGE_UPDATE_INFO="${APPIMAGE_UPDATE_INFO:-gh-releases-zsync|pezfisk|haulnix|latest|${APP_NAME}-x86_64.AppImage.zsync}"
export LDAI_UPDATE_INFORMATION="$APPIMAGE_UPDATE_INFO"
# Keep the output filename stable across versions so the update info above and
# the generated .zsync file stay valid.
export LDAI_OUTPUT="${APP_NAME}-x86_64.AppImage"

# Slint's winit backend loads these at runtime; linuxdeploy does not see them
# as NEEDED entries. Bundle them when the host has ldconfig.
LD_CONFIG=""
if command -v ldconfig >/dev/null 2>&1; then
    LD_CONFIG="$(command -v ldconfig)"
elif [ -x /sbin/ldconfig ]; then
    LD_CONFIG=/sbin/ldconfig
fi
# Nix's ldconfig has no system cache; don't let pipefail abort the build.
if [ -n "$LD_CONFIG" ] && ! "$LD_CONFIG" -p >/dev/null 2>&1; then
    LD_CONFIG=""
fi
LIB_ARGS=()
if [ -n "$LD_CONFIG" ]; then
    for lib in \
        libwayland-client.so.0 \
        libxkbcommon.so.0 \
        libxkbcommon-x11.so.0 \
        libfontconfig.so.1 \
        libfreetype.so.6 \
        libexpat.so.1 \
        libuuid.so.1 \
        libz.so.1; do
        path="$("$LD_CONFIG" -p 2>/dev/null | awk -v name="$lib" '$1 == name { print $NF; exit }' || true)"
        if [ -n "$path" ]; then
            LIB_ARGS+=(--library "$path")
        fi
    done
fi

rm -rf "$BUILD"
mkdir -p "$BUILD"
cd "$BUILD"
"$LINUXDEPLOY" \
    --appdir "$APPDIR" \
    --executable "$ROOT/target/release/$BINARY" \
    --desktop-file "$ROOT/assets/dev.invrs.haulnix.desktop" \
    --icon-file "$ROOT/assets/dev.invrs.haulnix.png" \
    "${LIB_ARGS[@]}" \
    --output appimage

OUTPUT="$BUILD/${APP_NAME}-x86_64.AppImage"
if [ ! -f "$OUTPUT" ]; then
    echo "error: linuxdeploy did not produce an AppImage" >&2
    exit 1
fi
ZSYNC="$OUTPUT.zsync"
if [ ! -f "$ZSYNC" ]; then
    echo "error: linuxdeploy did not produce a zsync file for updates" >&2
    exit 1
fi
cd "$ROOT"

mv "$OUTPUT" "$DIST/${APP_NAME}-x86_64.AppImage"
mv "$ZSYNC" "$DIST/${APP_NAME}-x86_64.AppImage.zsync"
echo
echo "Created $DIST/${APP_NAME}-x86_64.AppImage"
echo "Created $DIST/${APP_NAME}-x86_64.AppImage.zsync (upload it next to the AppImage)"
echo
echo "Requirements on the target machine: Steam, a Proton installation,"
echo "python3 (Proton's launcher script uses it) and xdg-utils (xdg-open)."
echo "The AppImage does not bundle Steam, Proton, the game, or GPU drivers."
