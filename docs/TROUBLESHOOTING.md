# Troubleshooting

## Additional requirements

Most dependencies are installed by default on a desktop Linux system, but check
these if something is missing:

- `xdg-utils` provides `xdg-open` for the dashboard's **Open** button. It is a
  package dependency of the DEB, RPM and Arch builds and is wrapped into the Nix
  package.
- `python3` is used by Proton's launcher script when Proton runs on the host.
  The Steam Flatpak sandbox uses the bundled POSIX shell helper instead.
- The launcher downloads Microsoft's native 64-bit `d3dcompiler_47.dll` (about
  4.3 MiB) from a pinned commit of a third-party mirror and verifies its MD5;
  the TruckersMP overlay needs it. The URL can be overridden with
  `HAULNIX_D3DCOMPILER_URL`. See `THIRD_PARTY_NOTICES.md` for the trust decision
  and mirror override.
- The native Linux build of the game does **not** need to be running, but keeping
  it installed helps with DLC entitlements under Proton.

The AppImage bundles fontconfig, freetype, Wayland and xkbcommon, but **not**
glibc, the GPU/X11 stack, Steam, Proton, the game, `python3`, or `xdg-utils`.

## Common problems

**Steam closes and reopens when I press Play (Flatpak)**

This is expected. The launcher restarts Flatpak Steam inside the sandbox where
Proton will run, waits for Steam to log in, and then starts the game. See
[Flatpak Steam](FLATPAK.md#flatpak-steam).

**The launcher window does not open (OpenGL error)**

If the OpenGL renderer cannot create a context, the launcher logs the error and
restarts itself with Slint's built-in software renderer, so the UI still opens.
To force the software renderer explicitly, start it with
`SLINT_BACKEND=winit-software haulnix`.

**"Could not reach the TruckersMP update server"**

The TruckersMP CDN has historically used Cloudflare address ranges that some
ISPs drop. For the CDN hostnames the launcher also tries a set of pinned
Cloudflare edge addresses and leaves DNS resolution to the HTTP client, which
avoids blocking startup on a broken resolver. You can override the addresses
explicitly with a comma-separated list:

```bash
HAULNIX_CDN_IPS=104.26.10.43,172.67.73.225 haulnix
```

The launcher still validates the `ets2mp.com` TLS certificate; the address is
only a network path.

**The game starts but TruckersMP does not appear**

The launcher refuses to start the game unless the core DLL is a valid 64-bit
Windows PE and the injector successfully loads it. If you still get a plain
single-player launch, check the activity log and:

- Re-run **Install / update client** so every official client file is present
  and checksum-verified.
- Make sure the selected Proton is 9 or 8, keep the rendering backend on
  **Direct3D 11**, and start Steam before playing. The launcher installs the
  native 64-bit `d3dcompiler_47.dll` automatically; Proton's vkd3d shader
  compiler currently crashes on TruckersMP's overlay shaders.
- OpenGL is available as a fallback, but the current TruckersMP client can fail
  to initialize the game's OpenGL device.
- Look at the injector log inside the Proton prefix:
  `drive_c/users/steamuser/Temp/haulnix-injector.log`.
- Check the game's `Documents/ETS2MP/Logs` directory for the TruckersMP client
  log.

**No Proton found / game not ready**

Install Proton 9.0 in Steam: *Library → Tools → Proton 9.0*. Then open the game
once with Steam Play forced on, so the Windows depot is downloaded and the
prefix is created. Press **Refresh** in the launcher.

**Crash mentioning `dstorage.dll`**

The launcher already passes `-nodstorage`, which disables DirectStorage. This
is the known workaround for the Windows build under Proton.

**Login dialog appears but credentials fail**

Log in with your TruckersMP account inside the game. The launcher never asks
for, stores, or transmits your TruckersMP password. It only downloads the
public client files from TruckersMP's update servers.

**DLC missing in multiplayer**

With Proton, TruckersMP needs the native Linux version of the game installed
(or at least a pending download) so Steam exposes DLC entitlements. Install the
native build alongside the Windows one.
