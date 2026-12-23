# CLI and file locations

## CLI

Launch `haulnix` with no arguments for the desktop UI.

```bash
haulnix --check                # print detected paths, games and Proton versions
haulnix --update --game ets2   # install/update the client files only
haulnix --launch --game ets2   # update, start Proton, wait for exit
haulnix --dry-run --game ets2  # print the resolved Proton command and environment
haulnix --game ats             # open the UI for ATS
haulnix --version
```

`--check` is useful for bug reports: it performs no network requests.

## Where things are stored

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
