# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

Nothing yet.

## [0.1.0] - not yet tagged

This is the first public release. It has not been tagged yet.

### Added

- Native Slint desktop UI with dashboard, server browser, Mods page, settings,
  and a live activity log.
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
  game, and printing the resolved Proton command.
- An inter-process `flock` mutex for mutating actions.
- Packaging for Nix, DEB, RPM, Arch Linux, and AppImage, including the
  third-party notices and bundled font licences.

## Known limitations

- The GUI, Proton launch, DLL injection, Flatpak Steam sandbox, and packaging
  paths are not covered by CI. They must be tested on a real system.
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
