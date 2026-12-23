# Game mods

The **Mods** page installs regular game mods; it does not modify the
TruckersMP client.

- Accepts a single `.scs` package, a `.zip` pack, or a `.7z` pack. For a
  multi-part ProMods download, select the `.7z.001` file: the launcher joins the
  numbered parts and then inspects the archive.
- Reads `manifest.sii` metadata when present and compares the declared
  `compatible_versions` with the game version from `game.log.txt`. A mismatch is
  a warning, not a block.
- Tracks installed files in `.haulnix-mods.json`. Uninstall removes only files
  the launcher installed; it refuses to remove files that were modified after
  installation, so a user-edited package is not deleted by accident.
- Enabling and disabling a mod is per profile in the in-game mod manager, not in
  this launcher.
- The **Browse…** button uses a native file dialog through the XDG desktop
  portal. The path field works without a portal.

TruckersMP only loads approved content: ProMods Europe on the ProMods servers
(exact supported version) and optionally ProMods Canada on ATS. Other mods and
local `/home` accessories are ignored or auto-kicked; check the official rules.
The launcher neither downloads nor mirrors ProMods.
