# Flatpak

## Flatpak Steam

The Flatpak build of Steam is supported. Steam's IPC sockets are private to its
Flatpak sandbox, so a Proton process started from the host cannot initialize
SteamAPI. When you press Play, the launcher restarts Steam inside a Flatpak
sandbox where Proton also runs: Steam closes and reopens, the launcher waits for
login, and then the game and TruckersMP start in that same sandbox. Your Steam
library, Proton prefix and login are reused.

The launcher needs the `flatpak` command on `PATH`; it is already present when
Steam itself is installed as a Flatpak. The login helper is a POSIX `sh` script,
so the Steam sandbox does not need `python3`, and the Steam root is passed both
as a sandbox filesystem and as an explicit helper argument. The helper detects
login from Steam's connection log, `loginusers.vdf`, and per-user
configuration, with a bounded grace period only when automatic login is
configured.

## Haulnix as a Flatpak [Experimental]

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

Build and install it locally with `./scripts/build-flatpak.sh`; see
[BUILDING.md](BUILDING.md#flatpak).
