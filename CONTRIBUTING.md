# Contributing

Thanks for helping improve TruckersMP Linux. This project is an unofficial
community launcher for the Windows TruckersMP client on Linux. Keep changes
focused and testable, and remember that the GUI, Proton, and Flatpak paths need
a real desktop to verify.

## Before you start

Open an issue before any change larger than a bug fix, and before adding a
dependency. Describe the problem and the proposed direction so the approach can
be agreed before code is written. Small documentation fixes and obvious bug
fixes can go straight to a pull request.

## Building

The supported development environment is the Nix flake:

```bash
nix develop
cargo run
```

On Debian or Ubuntu, install the build dependencies:

```bash
sudo apt-get install build-essential pkg-config mingw-w64 \
  libfontconfig1-dev libfreetype6-dev libgl1-mesa-dev libegl1-mesa-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-dev libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev
rustup component add rustfmt clippy
```

The minimum supported Rust version is 1.95. The MinGW-w64 cross compiler is
required because `build.rs` compiles `injector/inject.c` into
`truckersmp-inject.exe`. Set `TMP_INJECTOR_EXE` to use a prebuilt helper, or set
`MINGW_CC` and `MINGW_LDFLAGS` for a non-standard toolchain.

## Checks

Run the same checks as CI before opening a pull request:

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -W clippy::all -D warnings
cargo test --locked
cargo build --locked
```

When dependencies change, also run:

```bash
cargo machete
cargo deny check
```

`cargo test` currently runs 76 tests. CI runs on Ubuntu, but the GUI, Proton
launch, DLL injection, Flatpak Steam sandbox, and packaging paths cannot be
covered there. State clearly in the pull request what you tested on a real
system and what you could not test. A change that only passes CI is not
necessarily verified.

## Commits

Use Conventional Commit subjects in the style of the existing history, for
example:

- `fix(launch): ...`
- `feat(mods): ...`
- `docs: ...`
- `chore(deps): ...`

Keep the subject imperative and reasonably short. Each commit should build and
pass the checks on its own where practical.

## Licences

Contributions are accepted under the MIT license used by this project. By
submitting a change you confirm that you have the right to license it under
those terms. Do not add game files, Microsoft binaries, or other content that
cannot be redistributed. Third-party components and their terms belong in
`THIRD_PARTY_NOTICES.md`.
