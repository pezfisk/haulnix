# Haulnix

[![CI](https://github.com/pezfisk/haulnix/actions/workflows/ci.yml/badge.svg)](https://github.com/pezfisk/haulnix/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

A native Rust + [Slint](https://slint.dev) desktop launcher for
[TruckersMP](https://truckersmp.com), the multiplayer mod for **Euro Truck
Simulator 2** and **American Truck Simulator**, on Linux.

TruckersMP itself has no native Linux client: the games and the mod are Windows
binaries. This launcher installs the official mod files, starts the Windows game
through Proton, and injects the TruckersMP core DLL. Account login and server
selection happen inside the game, exactly as with the official Windows launcher.

> This is an unofficial community project. It is not affiliated with
> TruckersMP, SCS Software, or Valve.

## Features

- Native desktop UI (no Electron, no web view, no Windows launcher under Wine)
- Detects Steam libraries, the Windows build of ETS2/ATS, existing Proton
  prefixes, and Proton/GE-Proton/CachyOS installations
- Downloads and updates the official TruckersMP client files, verifying every
  file with its published MD5 checksum
- Bundled Windows injector, built from source, so no Windows launcher is
  needed
- Live TruckersMP server status from the public API
- Install and manage regular ETS2/ATS mods (`.scs`, `.zip`, and `.7z`/multi-part
  `.7z.001` packs) from the **Mods** page, with metadata and version warnings
- Guided first-run setup wizard that checks Steam, the Windows game build,
  Proton and the TruckersMP client, with a shortcut to reopen it from the
  dashboard
- One-click **Install & Play**, per-game settings, activity log, and a headless
  CLI for troubleshooting
- Optional GameMode, MangoHud and companion-app launcher settings
- Troubleshooting shortcuts for game/launcher logs and copyable diagnostics
- Optional single-player launch through the same Proton setup
- Game-version mismatch warning with the temporary Steam beta branch to use
- Built-in Changelog page for Haulnix release notes
- Sensible Linux defaults: Direct3D 11 with Microsoft's native shader compiler
  (required by the current TruckersMP overlay), `-nodstorage` (avoids a common
  Proton crash), and a recommendation for Proton 9/8
- Nix flake, AppImage build script, and a GitHub Actions release workflow

## Requirements

- Linux x86-64
- Steam (native or Flatpak) with the **Windows** build of ETS2 and/or ATS
  available through Proton.
  If the game directory has no `bin/win_x64`, enable Steam Play/Proton for the
  game in Steam once and start it once so Steam downloads the Windows depot.
- A Proton installation. **Proton 9.0 or 8.0 is recommended** (GE-Proton 9/10
  also works). Proton 11+ currently has Steam IPC problems when Proton is
  started outside of Steam.
- The launcher downloads Microsoft's native 64-bit `d3dcompiler_47.dll`
  (about 4.3 MiB) and verifies its MD5; the TruckersMP overlay needs it. The URL
  can be overridden with `HAULNIX_D3DCOMPILER_URL`.
- `xdg-utils` for the dashboard's **Open** button (`xdg-open`); it is a package
  dependency of the DEB, RPM and Arch builds and is wrapped into the Nix package.
- `python3` for Proton's launcher script when Proton runs on the host. The
  Steam Flatpak sandbox uses the bundled POSIX shell helper instead.
- Steam running and signed in while playing (the game and the mod need it).

The native Linux build of the game does **not** need to be running, but keeping
it installed helps with DLC entitlements under Proton.

## Install

### NixOS / Nix

```bash
# from a checkout
nix run .

# install into your profile
nix profile install .

# or build the package
nix build .
./result/bin/haulnix
```

The flake provides a development shell with Rust, the MinGW cross compiler used
for the injector, and the GUI runtime libraries:

```bash
nix develop
cargo run
```

### Other distributions (from source)

Build dependencies:

- Rust 1.95+
- A C compiler and `pkg-config`
- `fontconfig`, `freetype`, `libGL`, `wayland`, `libxkbcommon`, X11 libraries
- `x86_64-w64-mingw32-gcc` (MinGW-w64) to build the injector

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

### AppImage

A portable AppImage can be built on Ubuntu 22.04 (older glibc, wider
compatibility) or with the included GitHub Actions release workflow
(`.github/workflows/build.yml`):

```bash
sudo apt-get install build-essential pkg-config patchelf mingw-w64 \
  libfontconfig1-dev libfreetype6-dev libgl1-mesa-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev \
  libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev \
  librsvg2-bin libfuse2 squashfs-tools
./scripts/build-appimage.sh
```

On Nix, the `appimage` dev shell already contains the build toolchain:

```bash
nix develop .#appimage
./scripts/build-appimage.sh
# or, from the project root:
nix run .#build-appimage
```

The script downloads the pinned `linuxdeploy` AppImage (which bundles its
AppImage output plugin) into `.appimage-tools/` and verifies its SHA-256. Set
`LINUXDEPLOY=/path/to/linuxdeploy` to use an existing copy, or override both
`LINUXDEPLOY_URL` and `LINUXDEPLOY_SHA256` when updating the pin. On NixOS it
runs that builder through `appimage-run`; on other systems it uses
`APPIMAGE_EXTRACT_AND_RUN=1` when FUSE is unavailable. Where an AppImage cannot
be executed at all (for example inside a container), linuxdeploy is unpacked
with `unsquashfs` and run from the extracted copy instead.

To build the portable AppImage in a Podman container on any distribution, using
the same Ubuntu 22.04 base as the workflow:

```bash
./scripts/build-appimage-podman.sh
# --rebuild-image refreshes the cached builder image
```

The script builds a `haulnix-appimage-builder:22.04` image with the build
dependencies and a Rust toolchain, then runs `scripts/build-appimage.sh` in it.
Cargo's registry and target directory are kept in Podman volumes, so only the
checkout is shared with the host; the result is still
`dist/Haulnix-x86_64.AppImage`.

The result is `dist/Haulnix-x86_64.AppImage`. A Nix-built AppImage
contains Nix link paths and is intended for local testing on NixOS; the Ubuntu
workflow and the Podman build produce the portable artifact.

The Ubuntu 22.04 build links against glibc 2.35, so the portable artifact runs
on Ubuntu 22.04+, Debian 12+, Fedora 36+ and similar distributions. For older
distributions, build the AppImage in an older base image (for example Ubuntu
20.04). The AppImage bundles fontconfig, freetype, Wayland and xkbcommon, but
**not** glibc, the GPU/X11 stack, Steam, Proton, the game, `python3`, or
`xdg-utils`; those must exist on the target machine.

## Usage

Launch `haulnix` with no arguments for the desktop UI. The first run opens a
step-by-step setup guide: it detects Steam, the Windows game build, Proton and
the TruckersMP client, explains how to fix anything missing, and can start the
client download or open the relevant settings page. When Steam is missing, the
guide shows distro-specific installation instructions with a copyable command,
opens the default package manager through Flathub's
`flatpak+https://...flatpakref` link (falling back to Flathub in a browser), and
links to steampowered.com. Preinstalled but never-started Steam clients (such as
on Bazzite, SteamOS or Nobara) are detected and told to launch once instead of
being offered an installer. The guide can be skipped and reopened later with
the **Setup guide** button on the dashboard.

### CLI

```bash
haulnix --check                # print detected paths, games and Proton versions
haulnix --update --game ets2   # install/update the client files only
haulnix --launch --game ets2   # update, start Proton, wait for exit
haulnix --dry-run --game ets2  # print the resolved Proton command and environment
haulnix --game ats             # open the UI for ATS
haulnix --version
```

`--check` is useful for bug reports: it performs no network requests.

### Where things are stored

| What | Path |
| --- | --- |
| Settings | `~/.config/haulnix/config.json` |
| Client files | `~/.local/share/haulnix/TruckersMP` |
| Injector | `~/.local/share/haulnix/bin/haulnix-inject.exe` |
| Launcher log | `~/.local/share/haulnix/logs/launcher.log` |
| Game mods | `<prefix>/pfx/drive_c/users/<user>/Documents/<game>/mod` |
| Installed-mod manifest | `<game mod folder>/.haulnix-mods.json` |

The **Client directory** setting changes where the downloaded TruckersMP
client is stored. The **Game mod directory** setting is separate and controls
where regular ETS2/ATS `.scs` mods are installed; leave it empty to use the
game's Proton prefix. By default the game's own Steam Proton prefix
(`steamapps/compatdata/<appid>`) is used, so your existing profile, graphics
settings and controls are kept. If that prefix does not exist, a dedicated
prefix is created under the data directory.

### Game mods

The **Mods** page installs regular game mods; it does not modify the
TruckersMP client.

- Accepts a single `.scs` package, a `.zip` pack, or a `.7z` pack. For a
  multi-part ProMods download, select the `.7z.001` file: the launcher joins the
  numbered parts and then inspects the archive.
- Reads `manifest.sii` metadata when present and compares the declared
  `compatible_versions` with the game version from `game.log.txt`. A mismatch is
  a warning, not a block.
- Tracks installed files in `.haulnix-mods.json`. Uninstall removes
  only files the launcher installed; it refuses to remove files that were
  modified after installation, so a user-edited package is not deleted by
  accident.
- Enabling and disabling a mod is per profile in the in-game mod manager, not in
  this launcher.
- The **Browse…** button uses a native file dialog through the XDG desktop
  portal. The path field works without a portal.

TruckersMP only loads approved content: ProMods Europe on the ProMods servers
(exact supported version) and optionally ProMods Canada on ATS. Other mods and
local `/home` accessories are ignored or auto-kicked; check the official rules.
The launcher neither downloads nor mirrors ProMods.

### Flatpak Steam

The Flatpak build of Steam is supported. Steam's IPC sockets are private to its
Flatpak sandbox, so a Proton process started from the host cannot initialize
SteamAPI. The launcher therefore restarts Steam inside a Flatpak sandbox where
Proton also runs: Steam closes and reopens when you press Play, the launcher
waits for the usual login, and then the game and TruckersMP start in that same
sandbox. Your Steam library, Proton prefix and login are reused.

The launcher needs the `flatpak` command on `PATH`; it is already present when
Steam itself is installed as a Flatpak. The login helper is a POSIX `sh`
script, so the Steam sandbox does not need `python3`, and the Steam root is
passed both as a sandbox filesystem and as an explicit helper argument. The
helper detects login from Steam's connection log, `loginusers.vdf`, and
per-user configuration, with a bounded grace period only when automatic login
is configured.

### Haulnix as a Flatpak

A Flatpak build keeps the UI and file access inside the sandbox and runs Steam,
Proton, `wineserver`, `flatpak` and `xdg-open` on the host through
`flatpak-spawn`, so native and Flatpak Steam behave as they do without a
sandbox. The sandbox needs the `org.freedesktop.Flatpak` D-Bus permission,
read/write access to `~/.local/share/haulnix` and to the Steam directories
(including `~/.var/app/com.valvesoftware.Steam`, which `--filesystem=home`
does not cover), and read/write access to any game library outside the home
directory, such as `/mnt` or `/run/media`. Settings live in the Flatpak's own
`~/.var/app/dev.invrs.haulnix/config` directory; data stays in
`~/.local/share/haulnix` so the host can reach the client, injector and prefix.

## How it works

1. Steam is located through `libraryfolders.vdf`; each library is searched for
   `Euro Truck Simulator 2/bin/win_x64/eurotrucks2.exe` (or the ATS equivalent).
2. The client manifest is fetched from
   `https://update.ets2mp.com/files.json` (with
   `download-new.ets2mp.com` as a download fallback). Missing or changed files
   are downloaded from `download.ets2mp.com` and verified against their MD5.
   A local manifest caches file size and modification time so unchanged files
   are not re-hashed on every start. Files that TruckersMP stops publishing are
   moved to `.haulnix-obsolete/` rather than deleted. On networks that
   drop the CDN's Cloudflare address range, the launcher falls back to pinned
   reachable Cloudflare edge addresses for the same hostnames (TLS still
   validates the `ets2mp.com` certificate); override them with `HAULNIX_CDN_IPS`.
3. A small Windows helper (`injector/inject.c`, compiled with MinGW) starts the
   game suspended, loads `core_ets2mp.dll` / `core_atsmp.dll` into it, and
   resumes it. This is the same technique used by the official launcher. If the
   core DLL cannot be loaded, the helper aborts the suspended game instead of
   leaving you in single-player without noticing.
4. The launcher downloads Microsoft's native 64-bit `d3dcompiler_47.dll` from
   a pinned commit of a third-party mirror, verifies its MD5, installs it into
   the prefix's `system32`, and sets `WINEDLLOVERRIDES=d3dcompiler_47=n,b`.
   TruckersMP's D3D11 overlay compiles shaders that Proton's vkd3d compiler
   crashes on. Upstream only publishes MD5, so this is an integrity check, not
   a modern authenticity guarantee; see `THIRD_PARTY_NOTICES.md` for the trust
   decision and mirror override.
5. Proton runs the helper with `STEAM_COMPAT_DATA_PATH` pointing at the chosen
   prefix and `SteamAppId` set to the game's AppID. With Flatpak Steam, Steam is
   restarted inside a Flatpak sandbox and Proton runs in that same sandbox; this
   is required for SteamAPI to reach the Steam client.

## Troubleshooting

**Steam closes and reopens when I press Play (Flatpak)**

This is expected. The launcher restarts Flatpak Steam inside the sandbox where
Proton will run, waits for Steam to log in, and then starts the game. See
[Flatpak Steam](#flatpak-steam).

**The launcher window does not open (OpenGL error)**

If the OpenGL renderer cannot create a context, the launcher logs the error and
restarts itself with Slint's built-in software renderer, so the UI still opens.
To force the software renderer explicitly, start it with
`SLINT_BACKEND=winit-software haulnix`.

**"Could not reach the TruckersMP update server"**

The TruckersMP CDN has historically used Cloudflare address ranges that some
ISPs drop. For the CDN hostnames the launcher also tries a set of pinned
Cloudflare edge addresses and leaves DNS resolution to the HTTP client, which
avoids blocking startup on a broken resolver. You can override the addresses
explicitly with a comma-separated list:

```bash
HAULNIX_CDN_IPS=104.26.10.43,172.67.73.225 haulnix
```

The launcher still validates the `ets2mp.com` TLS certificate; the address is
only a network path.

**The game starts but TruckersMP does not appear**

The launcher now refuses to start the game unless the core DLL is a valid
64-bit Windows PE and the injector successfully loads it. If you still get a
plain single-player launch, check the activity log and:

- Re-run **Install / update client** so every official client file is present
  and checksum-verified.
- Make sure the selected Proton is 9 or 8, keep the rendering backend on
  **Direct3D 11**, and start Steam before playing. The launcher installs the
  native 64-bit `d3dcompiler_47.dll` automatically; Proton's vkd3d shader
  compiler currently crashes on TruckersMP's overlay shaders.
- OpenGL is available as a fallback, but the current TruckersMP client can fail
  to initialize the game's OpenGL device.
- Look at the injector log inside the Proton prefix:
  `drive_c/users/steamuser/Temp/haulnix-injector.log`.
- Check the game's `Documents/ETS2MP/Logs` directory for the TruckersMP client
  log.

**No Proton found / game not ready**

Install Proton 9.0 in Steam: *Library → Tools → Proton 9.0*. Then open the game
once with Steam Play forced on, so the Windows depot is downloaded and the
prefix is created. Press **Refresh** in the launcher.

**Crash mentioning `dstorage.dll`**

The launcher already passes `-nodstorage`, which disables DirectStorage. This
is the known workaround for the Windows build under Proton.

**Login dialog appears but credentials fail**

Log in with your TruckersMP account inside the game. The launcher never asks
for, stores, or transmits your TruckersMP password. It only downloads the
public client files from TruckersMP's update servers.

**DLC missing in multiplayer**

With Proton, TruckersMP needs the native Linux version of the game installed
(or at least a pending download) so Steam exposes DLC entitlements. Install the
native build alongside the Windows one.

## Development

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

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before
opening a change larger than a bug fix, and before adding a dependency.

- Report bugs with the [bug report form](https://github.com/pezfisk/haulnix/issues/new?template=bug_report.yml).
- Read [SECURITY.md](SECURITY.md) before reporting a security problem. Security
  issues must not be filed publicly.
- CI does not cover the GUI, Proton launch, DLL injection, Flatpak Steam
  sandbox, or packaging. Test those paths on a real system and describe what
  you tested.

## License

The launcher source is licensed under the MIT license. See
[LICENSE](LICENSE) for the full text, copyright (c) 2026 Marco Rodriguez.

The Windows injector is based on the technique and code of
[truckersmp-cli](https://github.com/truckersmp-cli/truckersmp-cli) (MIT) and the
original "inject" tool by mewrev. [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
is the authoritative attribution for the injector, and also lists the Rust
dependency licenses, the Slint royalty-free terms, the bundled font licenses,
and the trust decision for the third-party `d3dcompiler_47.dll` mirror.

Release packages and the AppImage include `THIRD_PARTY_NOTICES.md`.
