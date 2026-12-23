# Building from source

Prebuilt packages and an AppImage are available on the
[Releases](https://github.com/pezfisk/haulnix/releases) page. Follow this guide
only if you want to build Haulnix yourself or create your own packages.

## Build dependencies

- Rust 1.95+
- A C compiler and `pkg-config`
- `fontconfig`, `freetype`, `libGL`, Wayland, `libxkbcommon` and X11 libraries
- `x86_64-w64-mingw32-gcc` (MinGW-w64) to build the injector

On Debian or Ubuntu:

```bash
sudo apt-get install build-essential pkg-config mingw-w64 \
  libfontconfig1-dev libfreetype6-dev libgl1-mesa-dev libegl1-mesa-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-dev libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev
```

Build and run:

```bash
cargo build --release
./target/release/haulnix
```

If the MinGW compiler has a non-standard name or needs extra flags:

```bash
MINGW_CC=/path/to/x86_64-w64-mingw32-gcc \
MINGW_LDFLAGS="-L/path/to/mcfgthread/lib" \
cargo build --release
```

Set `HAULNIX_INJECTOR_EXE` to use a prebuilt injector instead of building it.

## Nix

```bash
# from a checkout
nix run .
nix profile install .
nix build .
./result/bin/haulnix

# development shell with Rust, MinGW and the GUI libraries
nix develop
cargo run
```

## AppImage

Build the portable AppImage on Ubuntu 22.04 (older glibc, wider compatibility)
or with the GitHub Actions release workflow (`.github/workflows/build.yml`).

On Ubuntu 22.04:

```bash
sudo apt-get install build-essential pkg-config patchelf mingw-w64 \
  libfontconfig1-dev libfreetype6-dev libgl1-mesa-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev \
  libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev \
  librsvg2-bin libfuse2 squashfs-tools
./scripts/build-appimage.sh
```

On Nix, use the `appimage` dev shell:

```bash
nix develop .#appimage
./scripts/build-appimage.sh
# or from the project root:
nix run .#build-appimage
```

Or build in a Podman container on any distribution, using the same Ubuntu 22.04
base as the workflow:

```bash
./scripts/build-appimage-podman.sh
# --rebuild-image refreshes the cached builder image
```

The script downloads the pinned `linuxdeploy` AppImage (which bundles its
AppImage output plugin) into `.appimage-tools/` and verifies its SHA-256. Set
`LINUXDEPLOY=/path/to/linuxdeploy` to use an existing copy, or override both
`LINUXDEPLOY_URL` and `LINUXDEPLOY_SHA256` when updating the pin. On NixOS it
runs the builder through `appimage-run`; on other systems it uses
`APPIMAGE_EXTRACT_AND_RUN=1` when FUSE is unavailable. Where an AppImage cannot
be executed at all (for example inside a container), linuxdeploy is unpacked
with `unsquashfs` and run from the extracted copy instead.

The result is `dist/Haulnix-x86_64.AppImage` and
`dist/Haulnix-x86_64.AppImage.zsync`. The AppImage embeds `gh-releases-zsync`
update information pointing at the latest GitHub release, so tools such as Gear
Lever and AppImageUpdate detect it and can auto-update it. Upload the `.zsync`
file alongside the AppImage; override `APPIMAGE_UPDATE_INFO` to point at a fork
or mirror.

The Ubuntu 22.04 build links against glibc 2.35, so the portable artifact runs
on Ubuntu 22.04+, Debian 12+, Fedora 36+ and similar distributions. For older
distributions, build in an older base image (for example Ubuntu 20.04). The
AppImage bundles fontconfig, freetype, Wayland and xkbcommon, but **not** glibc,
the GPU/X11 stack, Steam, Proton, the game, `python3`, or `xdg-utils`; those
must exist on the target machine. A Nix-built AppImage contains Nix link paths
and is intended for local testing on NixOS; the Ubuntu workflow and the Podman
build produce the portable artifact.

## Flatpak

Build and install the Flatpak locally with:

```bash
./scripts/build-flatpak.sh
```

This requires `flatpak-builder` and a manifest at
`flatpak/dev.invrs.haulnix.yml`. `flatpak/cargo-sources.json` is generated from
`Cargo.lock` with
[flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo);
see `flatpak/README.md`. See [FLATPAK.md](FLATPAK.md) for sandbox permissions
and runtime details.

## Project layout

```
src/
  main.rs      CLI entry point and the check/update/launch flows
  cli.rs       command-line parsing and help text
  model.rs     Game, rendering and shared model types
  config.rs    XDG paths and JSON settings
  detect.rs    Steam libraries, game installs, Proton versions
  runtime.rs   resolves the final game/Proton/prefix combination
  launch.rs    Proton command, injector, Flatpak helper, wineserver handling
  flatpak_helper.sh  POSIX shell login/launch helper for the Steam Flatpak
  lock.rs      inter-process lock for mutating actions
  util.rs      logging, atomic writes, hashing and path helpers
  tmp/         TruckersMP API, manifest cache and MD5 downloads
  mods/        game-mod directory, archive, manifest and install engine
  ui/          Slint UI bridge, actions, events, state and workers
assets/fonts/  bundled Inter and JetBrains Mono fonts and their licenses
ui/
  app.slint    window shell, rail, game switch and page routing
  theme.slint  shared colour tokens
  types.slint  server, Proton and installed-mod structures
  widgets.slint  buttons, fields, panels, status rows, server rows and toggles
  pages/       home, servers, mods, settings and log pages
injector/      tiny Windows DLL injector (C, MinGW)
```

The injector builds automatically through `build.rs`. Set `HAULNIX_INJECTOR_EXE` to
use a prebuilt helper instead (useful for packaging). Set `MINGW_CC` and
`MINGW_LDFLAGS` for non-standard cross toolchains.
