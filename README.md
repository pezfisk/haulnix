# Haulnix

[![CI](https://github.com/pezfisk/haulnix/actions/workflows/ci.yml/badge.svg)](https://github.com/pezfisk/haulnix/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

A native Rust + [Slint](https://slint.dev) desktop launcher for
[TruckersMP](https://truckersmp.com), the multiplayer mod for **Euro Truck
Simulator 2** and **American Truck Simulator**, on Linux.

TruckersMP has no native Linux client, so Haulnix installs the official mod
files, starts the Windows game through Proton and injects the TruckersMP core
DLL. Account login and server selection happen inside the game.

> Unofficial community project. Not affiliated with TruckersMP, SCS Software,
> or Valve.

## Features

- Native desktop UI with a guided first-run setup and one-click **Install & Play**
- Detects Steam libraries, the Windows game builds, Proton prefixes and
  Proton/GE-Proton/CachyOS installations
- Downloads and verifies the official TruckersMP client files
- Live TruckersMP server status
- Install and manage ETS2/ATS mods (`.scs`, `.zip`, `.7z` and multi-part packs)
- Per-game settings, optional GameMode, MangoHud and companion-app launchers
- Activity log, diagnostics and troubleshooting shortcuts
- Optional single-player launch through the same Proton setup
- Game-version mismatch warning with the matching temporary Steam beta branch

## Requirements

- Linux x86-64
- Steam (native or Flatpak) with the **Windows** build of ETS2 and/or ATS enabled
  through Proton
- A Proton installation; **Proton 9.0 or 8.0 is recommended** (GE-Proton 9/10
  also works; Proton 11+ currently has Steam IPC issues outside Steam)
- Steam running and signed in while playing
- A TruckersMP account (log in inside the game)

If the game directory has no `bin/win_x64`, enable Steam Play/Proton for the
game in Steam and start it once so Steam downloads the Windows depot.

## Install

Prebuilt packages are available on the
[Releases](https://github.com/pezfisk/haulnix/releases) page.

### AppImage

```bash
chmod +x Haulnix-x86_64.AppImage
./Haulnix-x86_64.AppImage
```

The AppImage includes update information, so Gear Lever and AppImageUpdate can
keep it up to date.

### Debian/Ubuntu

```bash
sudo apt install ./Haulnix-amd64.deb
```

### Fedora/RHEL

```bash
sudo dnf install ./Haulnix-x86_64.rpm
```

### Arch Linux

```bash
sudo pacman -U Haulnix-x86_64.pkg.tar.zst
```

### Nix

```bash
# from a checkout
nix run .
nix profile install .
```

### Flatpak [Experimental]

Build and install locally with `./scripts/build-flatpak.sh` (requires
`flatpak-builder`). See [docs/FLATPAK.md](docs/FLATPAK.md).

### From source

See [docs/BUILDING.md](docs/BUILDING.md).

## Usage

Launch `haulnix` with no arguments to open the desktop UI. On first run, the
setup wizard checks Steam, the Windows game build, Proton and the TruckersMP
client, and can start the client download for you. You can skip it and reopen it
later from the dashboard.

Pick a game and press **Install & Play**. Haulnix updates the TruckersMP client
if needed, starts the game through Proton and waits for it to exit. Use
**Settings** for the Proton version, rendering backend, GameMode/MangoHud,
companion apps, single-player launch and other options.

### Game mods

The **Mods** page installs regular `.scs`, `.zip` and `.7z` (including
multi-part `.7z.001`) game mods. TruckersMP only loads approved content, such as
ProMods on the ProMods servers; the launcher does not download or mirror mods.
See [docs/MODS.md](docs/MODS.md) for details.

### Flatpak Steam

Flatpak Steam is supported. When you press Play, Haulnix restarts Steam in a
Flatpak sandbox where Proton can reach SteamAPI, reusing your library, prefix
and login. See [docs/FLATPAK.md](docs/FLATPAK.md#flatpak-steam).

### CLI and file locations

See [docs/CLI.md](docs/CLI.md).

## Troubleshooting

- **No Proton found / game not ready:** install Proton 9.0 from *Library →
  Tools*, run the game once with Steam Play forced on, then press **Refresh**.
- **Game starts but TruckersMP does not appear:** re-run **Install / update
  client**, select Proton 9 or 8 and keep the backend on **Direct3D 11**.
- **Crash mentioning `dstorage.dll`:** Haulnix already passes `-nodstorage`.
- **DLC missing in multiplayer:** install the native Linux build alongside the
  Windows build so Steam exposes DLC entitlements.
- **Steam restarts when pressing Play (Flatpak):** expected; see
  [Flatpak Steam](docs/FLATPAK.md#flatpak-steam).

For logs, advanced requirements, CDN and renderer workarounds, and more, see
[docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening
a change larger than a bug fix or adding a dependency.

- Report bugs with the [bug report form](https://github.com/pezfisk/haulnix/issues/new?template=bug_report.yml).
- Read [SECURITY.md](SECURITY.md) before reporting a security issue; do not file
  security problems publicly.
- Build and development details are in
  [docs/BUILDING.md](docs/BUILDING.md).

## License

MIT; see [LICENSE](LICENSE), copyright (c) 2026 Marco Rodriguez. The Windows
injector is based on [truckersmp-cli](https://github.com/truckersmp-cli/truckersmp-cli)
and mewrev's original `inject` tool. See
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for full attributions and
third-party terms. Release packages and the AppImage include it.
