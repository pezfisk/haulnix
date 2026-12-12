# Engineering audit, 2026-11-25

This is a point-in-time engineering audit of `truckersmp-linux` at commit
`2e8c25b` (2026-11-25). It is a historical record of findings from that review,
not the project's issue tracker. The internal identifiers such as `P1-01` are
kept for traceability and are not live issue numbers. Current bugs and feature
requests belong in the GitHub issue tracker.

Baseline verification at audit time:

- `cargo fmt --check` — clean
- `cargo clippy --all-targets -- -W clippy::all -D warnings` — clean
- `cargo test --locked` — 7 passing
- `cargo machete` — clean
- `cargo deny check` — passes (duplicate-version warnings from Slint only)

The GUI, Wine/Proton, and Flatpak flows were not exercised in this environment.
Those findings come from code inspection and should be smoke-tested on a real
system before release.

## Fix status (2026-11-28)

The first pass (2026-11-26) fixed the highest-impact items in `69a6736`,
`4706643`, `3fd04d7`, `0f3030a` and `6ad668c`. A second pass closed the
remaining code-level findings:

| Item | Status | Note |
|---|---|---|
| P1-01 | Fixed | Flatpak-aware Play gate |
| P1-02 | Fixed, needs desktop smoke test | library→root ownership |
| P1-03 | Fixed | auto vs explicit game path |
| P1-04 | Fixed | transient status override |
| P1-05 | Fixed | mod state tracks game **and** client directory; reset starts a fresh check |
| P1-06 | Fixed | Windows argument quoting |
| P1-07 | Fixed in code, needs live Flatpak test | POSIX `sh` helper (no sandbox `python3`), explicit Steam root, connection-log/loginusers/userdata detection, game-only env |
| P1-08 | Fixed | shared launch environment; effective prefix |
| P1-09 | Fixed | stopping busy state |
| P1-10 | Fixed | manifest cache (size/mtime/MD5), stale files archived under `.truckersmp-linux-obsolete/` |
| P2-01 | Fixed | shared Proton resolution |
| P2-02 | Fixed | Proton root walking |
| P2-03 | Fixed | request ids + stale-reply rejection + 60 s hung-request timeout |
| P2-04 | Fixed | no DNS at resolver construction; scheme-aware default port |
| P2-05 | Fixed | `flock` on `<data dir>/launcher.lock` for UI/update/launch |
| P2-06 | Fixed | `xdg-open` child reaped off the UI thread; `xdg-utils` packaged |
| P2-07 | Fixed, needs SteamAPI smoke test | one launch environment for native and Flatpak |
| P2-08 | Fixed | explicit `Z:\...` paths passed to the injector |
| P2-09 | Fixed | launcher sets `TRUCKERSMP_INJECTOR_QUIET=1` |
| P2-10 | Fixed | unused `ureq` feature removed |
| P2-11 | Fixed | build inputs and unused env cleaned up |
| P2-12 | Fixed | API/manifest, per-file and per-sync size limits |
| P2-13 | Mitigated, documented | upstream only publishes MD5; pinned third-party DLL and trust decision in `THIRD_PARTY_NOTICES.md` |
| P2-14 | Fixed | fsync temp file + parent directory; invalid config preserved as `config.json.invalid-*` |
| P2-15 | Fixed | `OsString` `.part` path and percent-encoded URL segments |
| P3-01 | Fixed | CI quality job |
| P3-02 | Fixed in CI config, needs real CI run | PKGBUILD/makepkg |
| P3-03 | Fixed | pinned LinuxDeploy + SHA-256 |
| P3-04 | Fixed | `THIRD_PARTY_NOTICES.md`, font licenses and Slint terms shipped in DEB/RPM/Arch/AppImage/Nix |
| P3-05 | Fixed | README refreshed for the module split and new behaviour |
| P3-06 | Fixed | min sizes, shorter default height |
| P3-07 | Fixed | Inter and JetBrains Mono bundled under `assets/fonts/`, with licenses |
| P3-08 | Fixed | two-way overlay binding |
| P3-09 | Fixed | duplicate reset button removed |
| P3-10 | Reviewed | notable casts, stack buffers, long functions and duplicate match arms fixed; ~62 pedantic doc/style findings remain and pedantic lints are not enabled |
| P3-11 | Improved | 7 → 34 unit tests (config, lock, manifest, network limits/encoding, Flatpak helper, UI sequencing/mappings); no live GUI/Flatpak integration tests |
| P3-12 | Stale | duplicate AppImage workflow has been removed |
| P3-13 | Stale | `flake.nix` source filter now excludes `dist`, `AppDir` and `.appimage-*` |

### Remaining verification on a real system

These need a desktop, Steam, Proton or the release CI and cannot be proven in
this environment:

- P1-02 mixed native + Flatpak Steam root selection.
- P1-07 Flatpak login detection, `--filesystem` access without home permission,
  and Steam/Proton environment separation.
- P2-07 SteamAPI initialization in both native and Flatpak launches.
- P2-05 lock contention across two real processes (unit-tested in-process).
- Live client sync: download limits, manifest fast path, and stale-file archive.
- Bundled-font rendering and the GUI/Flatpak smoke test.
- P3-02 a real Arch CI run.



Severity:

- **P1** — user-visible bug or likely failed launch / data loss
- **P2** — correctness, security, performance or packaging risk
- **P3** — maintainability, documentation or UX polish

---

## P1 — highest impact

### P1-01 — Flatpak users cannot press Play when Steam is closed

**Where:** `ui/pages/home.slint:36-40`, `src/ui/state.rs:220`

`play-blocked` becomes true whenever `play-ready && !steam-running`. The Flatpak
path is explicitly designed to start Steam itself: `launch::stop_flatpak_steam`
and `flatpak_helper.py` start it inside the sandbox. With Steam closed, the
launch button is disabled and that code never runs. `README.md:168-173` says
Steam is restarted when Play is pressed.

**Fix direction:** expose a `steam-can-start` / flatpak flag to `HomePage`, and
do not treat the absence of a running Steam as a blocker when the launcher can
start it. Update the label/text accordingly.

### P1-02 — Mixed native + Flatpak Steam installations select the wrong root

**Where:** `src/detect.rs:82-93`, `:148-153`, `:168-190`,
`src/runtime.rs:82-83`, `src/launch.rs:355`

`detect()` uses `roots.first()` for `Steam.root` and `Steam.flatpak`, but
`steam_libraries` merges libraries from every root. If the game is in a Flatpak
library while native Steam is installed, the game is found but the launcher
uses the native root and `flatpak = false`. The game is then started outside
the Flatpak sandbox and SteamAPI fails. An explicit `STEAM_ROOT` is also sorted
behind a detected native root.

**Fix direction:** associate each library with the root that owns it, and use
the root belonging to the selected game. Preserve an explicit `STEAM_ROOT` as
the highest priority.

### P1-03 — Saving Settings pins the auto-detected game path as an override

**Where:** `src/ui/state.rs:140-146`, `src/ui/actions.rs:311-327`

`refresh_local` populates `settings-game-path` from the detected install even
when no override exists. `save_settings` writes that value back as
`config.ets2_path`/`ats_path`. Saving any unrelated setting converts
auto-detection into a hard path; if Steam later moves the library, the game
reports as missing.

**Fix direction:** distinguish automatic from explicit path selection. Keep the
field empty/placeholder while automatic, or track the auto value and do not
persist it unless the user edited it.

### P1-04 — Error status messages are immediately overwritten

**Where:** `src/ui/actions.rs:114-115`, `:135-137`, `:212-214`,
`src/ui/state.rs:289-290`

The error branches set `status_line` to "Client update failed", "Cannot start
the game" or "Could not start the game", then call `refresh_status`, which
writes the normal computed status whenever `!busy`. The error is only visible in
the log.

**Fix direction:** add a transient status override (consumed by
`refresh_status`), or avoid refreshing the status line after setting the error.

### P1-05 — `reset_paths` can leave stale or permanently "Checking" mod state

**Where:** `src/ui/actions.rs:363-377`, `src/ui/workers.rs:69-72`,
`src/ui/state.rs:87-95`

`reset_paths` increments `generation` and changes `mod_dir`, but does not start
a new mod check. The old check exits on generation mismatch. If the state was
`Checking`, it can remain there indefinitely. `mod_game` only tracks the game,
not the mod directory, so an old `UpToDate` state can also survive a directory
change when the new directory happens to contain the core DLL.

**Fix direction:** reset the mod state, clear `mod_game`, and start a fresh
mod check after path resets.

### P1-06 — Injector does not quote extra game arguments

**Where:** `injector/inject.c:107-121`

Each argument is rebuilt as `" %ls"`. Arguments containing spaces or quotes
(common in user-supplied `extra_args`) are split again by the game. The Windows
command line must quote/escape each argument.

**Fix direction:** implement Windows command-line argument quoting (or reuse a
well-tested helper) instead of joining with spaces.

### P1-07 — Flatpak helper has fragile assumptions

**Where:** `src/launch.rs:234`, `:238-250`, `:272-278`,
`src/flatpak_helper.py:14-22`, `:54-74`

- `--command=python3` assumes Python exists inside the Steam Flatpak runtime.
  The host having `python3` does not guarantee this.
- `flatpak_arguments` exposes game/proton/prefix/mod/injector paths but not
  `options.steam_root`, although the helper reads
  `STEAM_COMPAT_CLIENT_INSTALL_PATH/config/loginusers.vdf`. This only works if
  the Flatpak app happens to have home access.
- Login is detected by the `loginusers.vdf` mtime changing. If Steam does not
  rewrite that file on this launch, the helper waits 150 seconds and fails.
- Game environment (`SteamAppId`, `SteamGameId`, `WINEDLLOVERRIDES`,
  `LD_PRELOAD`) is applied to the whole Flatpak command, so Steam and the Python
  helper inherit it too. This can confuse Steam and load the overlay into
  Python.

**Fix direction:** expose the Steam root, use a reliable login/IPC check, and
apply game-only environment to the final Proton process rather than the helper
and Steam.

### P1-08 — `--check` and `--dry-run` do not match the real launch

**Where:** `src/main.rs:112`, `:166`, `:226-232`, `src/launch.rs:252-267`,
`:366-389`

- `--check` uses detected installs/prefixes and ignores `config.ets2_path`,
  `config.ats_path` and `config.prefix_path`.
- `--dry-run` prints `resolved.prefix` raw, while the real command uses
  `prefix_parent(&options.prefix)`. A configured `.../pfx` path therefore
  prints the wrong `STEAM_COMPAT_DATA_PATH`.
- The printed environment omits `SteamAppID`, `WINEDLLOVERRIDES`, `LD_PRELOAD`
  and overlay-related values, despite the README promising the exact command
  and environment.

**Fix direction:** centralize launch-option/env construction so diagnostics and
the real launch use the same values, and format them shell-safely.

### P1-09 — Stopping a game races with a new launch

**Where:** `src/ui/actions.rs:219-237`

`stop_game` clears `running` and `busy` before the detached `kill_wine` thread
finishes. A second click can start a new Proton process while the old
wineserver is still being killed.

**Fix direction:** keep a "stopping" busy state until `kill_wine` completes,
then clear it via an event.

### P1-10 — Manifest is written but never read; full re-hash on every check

**Where:** `src/tmp/manifest.rs:34-42`, `:169-181`, `check`/`sync`

`Manifest` is serialized but never read. Each startup check hashes all client
files (about 740 MiB), and each sync re-hashes them before downloading. Files
removed from the remote list are never deleted from the client directory.

**Fix direction:** either use the manifest for local size/mtime caching, or
remove the dead file. Consider a safe cleanup policy for obsolete files, with
an explicit product decision before deleting user data.

---

## P2 — correctness, security and robustness

### P2-01 — Custom Proton paths are displayed inconsistently

**Where:** `src/ui/state.rs:68-74`, `src/runtime.rs:68-80`

`runtime::resolve` falls back to `detect::proton_from_directory` for a
configured Proton path, but `refresh_local` only uses `proton_by_path` and then
the default. A manually configured Proton outside the detected list will launch
while the UI shows a different Proton.

**Fix direction:** share the Proton resolution logic between runtime and UI.

### P2-02 — `proton_from_directory` mishandles executable paths

**Where:** `src/detect.rs:346-357`

If the configured path is a file, its parent is treated as the Proton directory.
For `.../files/bin/proton`, `Proton.directory` becomes `.../files/bin`, so
`kill_wine` looks for `.../files/bin/files/bin/wineserver`.

**Fix direction:** walk up to the actual Proton root (directory containing
`proton` or `files/bin/proton`) and validate the result.

### P2-03 — Server/client-info requests have no request generation

**Where:** `src/ui/workers.rs:11-38`, `src/ui/events.rs`

Every refresh spawns another thread. A slow older server response can overwrite
a newer one, and rapid clicks create unbounded threads. Client-info requests
have the same race. Add a sequence number or an in-flight flag.

### P2-04 — `TmpResolver` blocking DNS and wrong default port

**Where:** `src/tmp/mod.rs:38-57`, `:96`

`TmpResolver::new` performs blocking `to_socket_addrs` calls for
`truckersmp.com` and `api.truckersmp.com` with no timeout. CLI `--update` can
hang on a broken resolver. The alternate port defaults to 443 even for `http`
URIs.

**Fix direction:** resolve with a timeout/asynchronously, or avoid resolving at
construction. Use the URI scheme to choose the default port.

### P2-05 — No inter-process lock

**Where:** `src/ui/mod.rs` (`Shared::mod_lock`), `src/tmp/*`

The lock is per process. Two launcher instances can update the same client
directory, `.part` files, manifest, injector temp file and config concurrently.

**Fix direction:** add a lock file in the data directory, or make all temp file
names process-unique and accept last-writer-wins with verification.

### P2-06 — `xdg-open` zombie and missing runtime dependency

**Where:** `src/ui/actions.rs:384`, `Cargo.toml` package metadata,
`.github/workflows/build.yml`, `README.md`

`xdg-open` is spawned and never waited for. `xdg-utils` is present in the Nix
wrapper but missing from DEB/RPM/Arch dependencies and the documented
requirements, so the "truckersmp.com" button can fail on minimal installs.

**Fix direction:** add `xdg-utils` to package metadata and docs; consider using
`std::process::Command::status` in a short-lived helper or reaping the child.

### P2-07 — Native and Flatpak launch environments differ

**Where:** `src/launch.rs:252-267` vs `:366-389`

Flatpak adds `SteamClientLaunch=1`, `SteamEnv=1`, and `SteamAppUser` (set by the
helper); native does not. This may affect SteamAPI initialization and should be
verified. Use one shared environment builder.

### P2-08 — Injector relies on implicit Wine Unix-path translation

**Where:** `src/launch.rs:191-193`, `injector/inject.c:56-70`, `:137`

The launcher passes Linux paths as argument values to a Windows executable.
This works only because Wine maps the current drive to `Z:` for absolute Unix
paths. Convert to `Z:\...` (or use `winepath -w`) explicitly for robustness.

### P2-09 — Injector error dialogs can block headless launches

**Where:** `injector/inject.c:250-269`

`MessageBoxW` is used for fatal errors. Under a headless/CLI launch the dialog
can block instead of returning an error. Add a quiet/headless mode or prefer
the log file when no interactive desktop is available.

### P2-10 — Unused `ureq` JSON feature

**Where:** `Cargo.toml:26`

`ureq`'s `json` feature is enabled, but the code uses `serde_json::from_str`
directly and no ureq JSON helpers. Removing the feature trims the dependency
graph.

### P2-11 — `build.rs` misses rebuild inputs and emits unused env

**Where:** `build.rs:7-10`, `:25`, `:41`, `:64`

- Changes to `assets/` (the window icon) do not trigger a Slint rebuild.
- `MINGW_LDFLAGS` changes do not trigger a rebuild.
- `cargo:rustc-env=TMP_INJECTOR_EXE=...` is emitted but no code reads it.

Add `rerun-if-changed=assets`, `rerun-if-env-changed=MINGW_LDFLAGS`, and remove
the unused env or use it.

### P2-12 — No response size limits

**Where:** `src/tmp/api.rs` (`fetch_text`), `src/tmp/download.rs`

Manifest/API responses are read into memory without a cap, and downloads have
no maximum size. A misbehaving or compromised server can cause large
allocations or fill the disk.

**Fix direction:** enforce reasonable limits (manifest/API in MiB, individual
client files and total sync size).

### P2-13 — MD5 and third-party shader compiler source

**Where:** `src/tmp/download.rs`, `src/tmp/api.rs`

Client files and `d3dcompiler_47.dll` are verified with MD5. MD5 is not a
modern integrity/authenticity primitive. The DLL comes from a pinned commit in a
third-party GitHub repository. The upstream TruckersMP protocol only publishes
MD5, so this is partly unavoidable, but the third-party DLL URL and checksum
deserve a documented trust decision or mirror.

### P2-14 — Config write durability and fallback

**Where:** `src/config.rs:80-112`

`Config::save` does not `fsync` the temporary file or directory, and `load`
silently replaces an invalid config with defaults (after a stderr warning).
Consider syncing before rename and preserving/backing up an invalid config.

### P2-15 — Download path/URL edge cases

**Where:** `src/tmp/download.rs:564`, `src/tmp/download.rs` URL construction

The `.part` path uses `destination.display()`, which is lossy for non-UTF-8
paths. Remote paths are appended to URLs without percent-encoding. Use
`OsString`/`Path` construction and URL-encode path segments.

---

## P3 — build, CI, docs and polish

### P3-01 — CI does not run quality checks

**Where:** `.github/workflows/build.yml`, `.github/workflows/appimage.yml`

No `cargo fmt --check`, Clippy, tests, `cargo machete` or `cargo deny` job.
Release builds can succeed while tests or lints are broken. Tools installed by
CI (`cargo-deb`, `cargo-generate-rpm`) and containers (`fedora:latest`,
`archlinux:latest`) are unpinned.

**Fix direction:** add a `check` job and pin tool versions/images.

### P3-02 — Arch package is hand-built and incomplete

**Where:** `.github/workflows/build.yml` (`build-arch`)

The archive contains only `.PKGINFO` and `usr`, without the `.MTREE` /
`.BUILDINFO` metadata normally produced by `makepkg`, and it omits
`xdg-utils`. Prefer a PKGBUILD/makepkg or add the missing metadata.

### P3-03 — LinuxDeploy is downloaded without a checksum

**Where:** `scripts/build-appimage.sh:49-50`

The script fetches the `continuous` AppImage from GitHub without verifying a
checksum or signature. Pin a release and verify a SHA-256 for reproducible,
trustworthy release builds.

### P3-04 — Third-party license notices are not shipped

**Where:** release packaging, `LICENSE`

The binary links MIT/Apache/BSD/Slint-licensed crates, but release artifacts
contain only the project MIT license. Add a third-party notices file (including
Slint's royalty-free terms) and ship it in packages/AppImage.

### P3-05 — README is stale and contradictory

**Where:** `README.md:233`, `:258`, `:290`, `:293`

- The development tree still lists `src/ui.rs` and `src/tmp.rs` after the module
  split; `cli.rs`, `ui/` and `tmp/` are missing.
- "Game starts but TruckersMP does not appear" is duplicated.
- The `--dry-run` promise conflicts with the incomplete environment output.
- File counts (`176`) and injector size (`54 KiB`) are hardcoded and may drift.

### P3-06 — Default window size is not small-screen friendly

**Where:** `ui/app.slint:14-15`, `ui/pages/home.slint` layout

The window is 1180×790 with no minimum size. On 1366×768 the bottom of Settings
can be off-screen, and resizing below the fixed Home layout clips content.
Add `min-width`/`min-height` and/or make the layout responsive.

### P3-07 — Fonts are assumed, not bundled

**Where:** `ui/theme.slint`, `ui/app.slint`

`Inter` and `JetBrainsMono Nerd Font Mono` are assumed. Missing fonts change
metrics and layout. Bundle fonts or use a well-defined fallback stack.

### P3-08 — Overlay toggle binding is one-way

**Where:** `ui/pages/settings.slint:262-264`, `ui/widgets.slint:451-456`

The Toggle mutates its own `checked` property, while the parent supplies a
one-way binding. The binding is broken after the first click, so later
programmatic changes may not be reflected. Use a two-way binding or let the
callback drive the state.

### P3-09 — Duplicate "Reset overrides" button

**Where:** `ui/pages/settings.slint`

"Reset overrides" appears both in the Game installation panel and in the bottom
action row. Remove one or clarify their scopes.

### P3-10 — Pedantic Clippy findings

`cargo clippy -W clippy::pedantic` reports about 70 items, mostly docs, casts
and style. Notable real items:

- `i64` server fields cast to `i32` in `src/ui/events.rs`
- `usize`/`u64` to `f32` progress conversions in `src/tmp/manifest.rs` and
  `src/tmp/download.rs`
- 64 KiB stack buffers in `src/tmp/download.rs`
- 111/112-line functions in `src/ui/state.rs`
- duplicated match arms in `src/tmp/manifest.rs:73-77`

These are not release blockers, but should be reviewed before enabling
pedantic lints.

### P3-11 — Test coverage is thin

Only seven unit tests exist. There are no tests for:

- config save/load and path overrides
- the new `GameKind` / `AppPage` / `ServerFilter` mappings
- runtime resolution with custom game/Proton/prefix paths
- download/check behavior against a local mock server
- Flatpak helper login detection
- UI or injector smoke tests

### P3-12: Duplicate AppImage workflow (stale)

**Status: stale.** The duplicate `.github/workflows/appimage.yml` workflow has
been removed. Only the `build-appimage` job in
`.github/workflows/build.yml` remains. The original finding is kept for
traceability:

`.github/workflows/appimage.yml` and the `build-appimage` job in
`.github/workflows/build.yml` build the same artifact. Consolidate to avoid
drift and duplicate CI cost.

### P3-13: Nix source filter includes build leftovers (stale)

**Status: stale.** The `cleanSourceWith` filter in `flake.nix` now excludes
`dist`, `AppDir`, and `.appimage-*` in addition to `target`, `result`, `.git`,
and `.direnv`. The original finding is kept for traceability:

The filter excludes `target`, `result`, `.git` and `.direnv` but not `dist`,
`AppDir`, `.appimage-*`. Add those exclusions to keep the Nix store closure
small.
