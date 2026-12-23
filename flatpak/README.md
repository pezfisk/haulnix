# Flatpak build

`cargo-sources.json` is generated from `Cargo.lock` with
[flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo)
at commit `9d86d336a39b9af38b86f114b6ce5820fe260f91`:

```bash
uv run flatpak-cargo-generator.py Cargo.lock -o flatpak/cargo-sources.json
```

The manifest (`dev.invrs.haulnix.yml`) is deliberately not kept here: Flathub's
submission policy requires the manifest to be authored by the project
maintainer. Put it next to `cargo-sources.json` and build with
`scripts/build-flatpak.sh`, which installs the result for the current user.

The build uses `org.freedesktop.Platform` / `org.freedesktop.Sdk` 26.08 with
the `org.freedesktop.Sdk.Extension.rust-stable` and
`org.freedesktop.Sdk.Extension.mingw-w64` extensions. The Flatpak runs Steam,
Proton, `wineserver`, `flatpak` and `xdg-open` on the host through
`flatpak-spawn`, so its permissions must include `org.freedesktop.Flatpak` and
read/write access to the Steam directories; see [../docs/FLATPAK.md](../docs/FLATPAK.md)
for the full list and runtime details.
