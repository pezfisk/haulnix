#!/usr/bin/env bash
#
# Build the portable AppImage inside a Podman container.
#
# The container is Ubuntu 22.04, the same base the release workflow uses, so the
# binary links against glibc 2.35 and runs on Ubuntu 22.04+, Debian 12+, Fedora
# 36+ and similar distributions, instead of carrying the host's (NixOS) link
# paths. FUSE is not needed: build-appimage.sh sets APPIMAGE_EXTRACT_AND_RUN=1
# and, where the host's binfmt_misc AppImage handler makes AppImages unrunnable
# inside the container, unpacks linuxdeploy instead of executing it.
#
# Usage:
#   ./scripts/build-appimage-podman.sh                # build
#   ./scripts/build-appimage-podman.sh --rebuild-image # refresh the builder image
#
# Output: dist/Haulnix-x86_64.AppImage and dist/Haulnix-x86_64.AppImage.zsync
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

IMAGE="${IMAGE:-localhost/haulnix-appimage-builder:22.04}"
BASE_IMAGE="${BASE_IMAGE:-docker.io/library/ubuntu:22.04}"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)}"
OUTPUT="dist/Haulnix-x86_64.AppImage"

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "error: $1 is required ($2)" >&2
        exit 1
    fi
}

REBUILD=0
for arg in "$@"; do
    case "$arg" in
        --rebuild-image) REBUILD=1 ;;
        -h|--help)
            awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' \
                "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "error: unknown argument: $arg" >&2
            exit 1
            ;;
    esac
done

need podman "install podman"

if [ "$REBUILD" = 1 ] || ! podman image exists "$IMAGE"; then
    echo "Building builder image $IMAGE…"
    podman build \
        --build-arg "BASE_IMAGE=$BASE_IMAGE" \
        --tag "$IMAGE" \
        - <<'EOF'
ARG BASE_IMAGE=docker.io/library/ubuntu:22.04
FROM ${BASE_IMAGE}

ARG DEBIAN_FRONTEND=noninteractive

# Same dependency set as the AppImage job in .github/workflows/build.yml.
# APT::Sandbox::User=root keeps apt from dropping privileges to its _apt user,
# which fails in a rootless container that has no subordinate UID range. The
# fontconfig-config postinst would then try `chown root:staff` on a directory it
# just created, and group 50 is not mapped there either; pre-creating the
# directory makes its `if mkdir` guard skip the chown.
RUN mkdir -p /usr/local/share/fonts \
    && apt-get -o APT::Sandbox::User=root update \
    && apt-get -o APT::Sandbox::User=root install -y --no-install-recommends \
        build-essential pkg-config patchelf file \
        curl ca-certificates git \
        mingw-w64 \
        libfontconfig1-dev libfreetype6-dev libgl1-mesa-dev libegl1-mesa-dev \
        libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
        libx11-dev libxcursor-dev libxi-dev libxrandr-dev \
        libxinerama-dev librsvg2-bin squashfs-tools \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --profile minimal --default-toolchain stable --no-modify-path

WORKDIR /work
EOF
fi

mkdir -p dist

# Cargo's registry and build cache live in named volumes so rebuilds do not
# re-download or recompile everything; the checkout itself is bind-mounted.
echo "Building $VERSION in Podman…"
podman run --rm \
    --volume "$ROOT":/work:Z \
    --volume haulnix-appimage-cargo-registry:/usr/local/cargo/registry \
    --volume haulnix-appimage-cargo-git:/usr/local/cargo/git \
    --volume haulnix-appimage-target:/work/target \
    --env VERSION="$VERSION" \
    --env CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}" \
    --workdir /work \
    "$IMAGE" ./scripts/build-appimage.sh

if [ ! -f "$OUTPUT" ]; then
    echo "error: expected $OUTPUT was not produced" >&2
    exit 1
fi
if [ ! -f "$OUTPUT.zsync" ]; then
    echo "error: expected $OUTPUT.zsync was not produced" >&2
    exit 1
fi

echo
echo "Created $OUTPUT"
ls -lh "$OUTPUT" "$OUTPUT.zsync"
