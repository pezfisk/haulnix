# Security policy

## Reporting a vulnerability

Do not open a public issue for a security problem. Report it privately through
GitHub: open the repository **Security** tab and choose **Report a
vulnerability**. That form reaches the maintainer without disclosing the issue
publicly. Include the launcher version, the output of `haulnix --check`, the
relevant part of `~/.local/share/haulnix/logs/launcher.log`, and enough detail
to reproduce the problem.

There is no guaranteed response time, but reports are read and handled as
quickly as possible. Please allow time for a fix before publishing details.

## Supported versions

The latest release and the current `main` branch receive security fixes. Older
releases are not maintained separately.

## What the launcher does that is security relevant

This launcher downloads and executes binaries, so its trust assumptions should
be explicit.

- It builds and executes `haulnix-inject.exe`. `build.rs` compiles
  `injector/inject.c` with MinGW-w64, and the launcher runs the resulting helper
  through Proton. The helper starts the game suspended and injects the
  TruckersMP core DLL with `CreateRemoteThread` and `LoadLibraryW`. A replaced
  injector executable or core DLL therefore has the same privileges as the game
  process.
- When Haulnix runs as a Flatpak, it asks the host to start Steam, Proton,
  `wineserver` and `xdg-open` through `flatpak-spawn --host`, plus a constant
  `sh` snippet that checks whether Steam is running. Those processes execute
  with the user's privileges outside the sandbox, which is why the Flatpak
  requires the `org.freedesktop.Flatpak` permission.
- It downloads the TruckersMP client from `update.ets2mp.com` and the
  `download*.ets2mp.com` CDN. Every downloaded client file is verified with its
  published MD5 checksum. MD5 is used only because that is all upstream
  publishes. TLS certificate validation is the real transport guarantee; the
  checksum detects corrupt or incomplete downloads but is not a modern
  authenticity primitive.
- It downloads Microsoft's native 64-bit `d3dcompiler_47.dll` from a pinned
  commit of a third-party mirror, verifies its MD5, and installs it into the
  Proton prefix `system32` directory. `HAULNIX_D3DCOMPILER_URL` overrides the
  source URL for trusted mirrors. The file is not part of this repository.
- It can bypass DNS for the CDN hostnames by connecting to pinned Cloudflare
  edge addresses. The HTTP client still validates the `ets2mp.com`
  certificates for those hostnames. `HAULNIX_CDN_IPS` overrides the addresses.
- It never handles TruckersMP credentials. Login and server selection happen
  inside the game.

The launcher runs with the privileges of the user who starts it and does not
request or require root. Settings, downloaded client files, logs, and the
injector live under the user's XDG directories.

## Out of scope

The following are outside the scope of this project's security policy:

- Vulnerabilities in TruckersMP, Euro Truck Simulator 2, American Truck
  Simulator, Steam, Proton, Wine, or Microsoft's `d3dcompiler_47.dll`.
- The MD5-only verification design for TruckersMP client files. This is a
  documented upstream constraint, not a choice the launcher can change.
- Compromise of the upstream TruckersMP download servers or the third-party
  `d3dcompiler_47.dll` mirror, except where this launcher mishandles their
  responses or URLs.
- Issues that require an attacker to already control the user's account,
  Steam library, Proton prefix, or local files.
