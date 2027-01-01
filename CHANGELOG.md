# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- Raised the per-file download limit from 256 MiB to 1 GiB. TruckersMP now
  publishes a client file larger than the old limit, which made every new
  client installation stop partway.

## [0.3.0] - 2026-12-22

This release focuses on first-run setup, launch options and in-app diagnostics.

### Added

- Guided first-run setup wizard covering Steam, the Windows game build, Proton
  and the TruckersMP client, with per-step actions and a **Setup guide** button
  on the dashboard to reopen it. Existing configurations are not interrupted by
  the guide after upgrading.
- Optional GameMode and MangoHud support for native Steam launches. Settings
  shows install instructions when the tools are missing and the launcher wraps
  the Proton command when they are enabled.
- Optional companion app launcher in Settings: starts a Linux executable,
  AppImage or wrapper script before the game and waits for a configurable
  delay, so VTC tools such as Trucky or TrucksBook are ready when the game
  starts.
- Troubleshooting shortcuts in Settings for the game log, TruckersMP logs,
  profiles, launcher log and injector log, plus a copyable local diagnostics
  summary for bug reports.
- **Launch single-player** action on Home that starts the selected game through
  Proton without loading the TruckersMP client or injector.
- Game-version mismatch notice on Home when the installed ETS2/ATS version
  differs from the version TruckersMP currently supports, including the Steam
  beta branch to select when the game is newer.
- Built-in Changelog page showing Haulnix release notes from this repository's
  `CHANGELOG.md`.
- When Steam is missing, the setup guide detects the distribution and shows
  tailored install instructions with a copyable terminal command, opens the
  default package manager through Flathub's `flatpak+https://...flatpakref`
  link (falling back to the Flathub site), and links to steampowered.com;
  unsupported distributions are pointed to their package manager and the Steam
  Flatpak. Preinstalled but not-yet-started Steam on Bazzite, SteamOS and Nobara
  is detected and asked to launch once instead of being offered an installer.

## [0.2.0] - 2026-12-13

The project is now Haulnix. The Flatpak application ID is `dev.invrs.haulnix`.

### Changed

- Renamed the project, binary and packages from TruckersMP Linux to Haulnix.
- The injector, Flatpak helper, launcher log and internal manifest files also
  use the new name.
- Configuration and data moved to `~/.config/haulnix` and
  `~/.local/share/haulnix`. Existing configuration, client files and mod
  manifests are migrated on first start; the data directory is moved, not
  copied, so a 0.1.0 build will not find it afterwards.
- Environment overrides are now `HAULNIX_DATA_DIR`, `HAULNIX_MOD_DIR`,
  `HAULNIX_CDN_IPS`, `HAULNIX_D3DCOMPILER_URL`, `HAULNIX_FILES_URL`,
  `HAULNIX_DOWNLOAD_URL`, `HAULNIX_API_URL`, `HAULNIX_INJECTOR_EXE` and
  `HAULNIX_FLATPAK_LOGIN_TIMEOUT`. The previous `TRUCKERSMP_*` and `TMP_*`
  names are no longer read.
- The desktop file, icon and AppStream metadata use the `dev.invrs.haulnix`
  application ID.

### Added

- AppStream metadata for software centers and Flathub.
- URLs open through the XDG desktop portal, with `xdg-open` as a fallback.
- Host command delegation for a sandboxed Flatpak build: Steam, Proton,
  `wineserver`, `flatpak` and `xdg-open` run on the host through `flatpak-spawn`.

## [0.1.0] - 2026-12-12

This is the first public release. The GUI, Proton launch, DLL injection,
Flatpak Steam support, game mods, and packages were verified on a real system.

### Added

- Native Slint desktop UI with a dashboard, server browser, Mods page, settings,
  and a live activity log.
- Dashboard with a game switch, detected install status, live server status,
  client install and update, and Install & Play.
- Server browser with per-game filters for the TruckersMP public server list.
- Steam library and Proton detection, including native and Flatpak Steam,
  Windows game builds, existing Proton prefixes, and Proton, GE-Proton, and
  CachyOS installations.
- TruckersMP client installer with MD5 verification, a local manifest cache
  keyed on file size and modification time, and safe handling of files that
  upstream stops publishing.
- Embedded Windows injector compiled from `injector/inject.c` by `build.rs`.
  It starts the game suspended and loads the TruckersMP core DLL.
- Proton launch environment with `-nodstorage`, a native 64-bit
  `d3dcompiler_47.dll` installed into the prefix `system32`, and
  `WINEDLLOVERRIDES` set for the TruckersMP overlay.
- Flatpak Steam support through a POSIX shell helper that restarts Steam inside
  the sandbox where Proton runs.
- Mods page supporting `.scs`, `.zip`, and multi-part `.7z` archives, with
  `manifest.sii` metadata checks, install tracking, and safe uninstall.
- Live TruckersMP server status from the public API.
- Headless CLI for checking detected paths, updating the client, launching a
  game, and printing the resolved Proton command and environment.
- Packaging for Nix, DEB, RPM, Arch Linux, and AppImage, including the
  third-party notices and bundled font licences.

### Changed

- Native and Flatpak launches now share one game environment, so SteamAPI,
  overlay, and Wine settings behave the same in both paths.
- Flatpak Steam is restarted inside the sandbox where Proton runs, using a
  POSIX `sh` helper and an explicit Steam root.
- Windows command lines are assembled with correct quoting, and Unix paths are
  passed to the injector as explicit `Z:\...` paths.
- Client updates use the manifest cache and archive files that upstream stops
  publishing under `.truckersmp-linux-obsolete/`.
- The UI uses typed page, game, and server filter values and rejects stale
  refresh replies.

### Fixed

- Play is no longer blocked when Flatpak Steam is closed and the launcher can
  start it.
- Saving unrelated settings no longer turns an auto-detected game path into a
  manual override.
- Client update and launch errors remain visible in the status line.
- Mod state resets cleanly after the game or client directory changes.
- Stopping a game keeps the UI busy until the old wineserver has exited.
- Downloads enforce size limits, encode URL path segments, and handle
  non-UTF-8 `.part` paths.
- `xdg-open` is reaped off the UI thread, and `xdg-utils` is declared by every
  package.
- The OpenGL path falls back to Slint's software renderer when a GL context
  cannot be created.
- Configuration writes are fsynced and invalid configurations are preserved
  instead of being silently replaced.

### Security

- Every TruckersMP client file is checked against its published MD5 checksum.
  TLS certificate validation is the transport guarantee.
- CDN hostnames can fall back to pinned Cloudflare edge addresses, overridable
  with `TMP_CDN_IPS`.
- `d3dcompiler_47.dll` is fetched from a pinned third-party mirror commit,
  verified with MD5, and can be redirected with `TMP_D3DCOMPILER_URL`.
- An inter-process `flock` serializes mutating actions, and configuration
  writes are atomic.
- The launcher never asks for or stores TruckersMP credentials.

## Known limitations

- TruckersMP client files and `d3dcompiler_47.dll` are verified with MD5 only.
  This is a documented upstream constraint; TLS validation is the transport
  guarantee.
- `d3dcompiler_47.dll` is fetched from a pinned commit of a third-party mirror.
  Packagers should review the trust decision in `THIRD_PARTY_NOTICES.md`.
- Proton 11 and newer currently have Steam IPC problems when Proton is started
  outside Steam. Proton 9 and 8 are recommended.
- There is no native Linux TruckersMP client. Login, server selection, and mod
  approval happen inside the game.
- Flatpak Steam closes and reopens when Play is pressed so Steam and Proton can
  share one sandbox.
- The launcher does not download or mirror ProMods and does not enforce
  TruckersMP's approved-mod rules.
- Only Linux x86-64 is supported.
