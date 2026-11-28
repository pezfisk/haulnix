# Injector

`inject.c` is a minimal Windows GUI subsystem executable that:

1. finds `bin/win_x64/eurotrucks2.exe` or `amtrucks.exe` in the game directory,
2. starts it suspended,
3. writes the path of `core_ets2mp.dll` / `core_atsmp.dll` into the suspended
   process and runs `LoadLibraryW` there with `CreateRemoteThread`,
4. resumes the game.

It is built automatically by `build.rs` with
`x86_64-w64-mingw32-gcc` and embedded in the Rust binary. At launch it is
written to the launcher's data directory and passed to Proton's `run` command.

The technique is the same one used by the official Windows launcher and by
[truckersmp-cli](https://github.com/truckersmp-cli/truckersmp-cli), whose C
injector is MIT licensed and served as the starting point here. This version
uses wide-character paths, a GUI subsystem (no console window flash), and
writes fatal errors to `%TEMP%\truckersmp-linux-injector.log` and, unless quiet
mode is enabled, a message box.

## Command line

```text
truckersmp-inject.exe <game-dir> <mod-dir> [game options...]
```

`<game-dir>` and `<mod-dir>` are Windows paths. The launcher now converts its
absolute Unix paths to explicit `Z:\...` paths instead of relying on Wine's
implicit command-line translation. Each game option is forwarded
with Windows command-line quoting, so arguments containing spaces, embedded
quotes or backslashes survive the game's own parsing unchanged, and an empty
argument stays empty. When no game options are supplied, the injector adds the
defaults `-nointro -64bit`.

Paths and the assembled command line are length-checked against the Windows
limit of 32767 characters. Any overflow is reported as an error instead of
silently truncating a path or argument.

## Error reporting and headless launches

Fatal errors are appended to `%TEMP%\truckersmp-linux-injector.log` and then
shown in a message box. That dialog blocks a non-interactive launch, so set
`TRUCKERSMP_INJECTOR_QUIET` to a non-empty value other than `0`, `false`, `no`
or `off` to suppress it:

```bash
TRUCKERSMP_INJECTOR_QUIET=1
```

The launcher sets this in the game launch environment for every launch, so a
CLI or headless start cannot block on a dialog. In quiet mode the log is still
written, an additional UTF-8 copy is sent to stderr, and the injector returns a
nonzero exit code on failure. When the injector is run by hand, setting the
variable before starting it enables the same behavior; the default
(interactive) behavior is unchanged when the variable is unset.

Build manually:

```bash
x86_64-w64-mingw32-gcc inject.c -o truckersmp-inject.exe \
  -O2 -municode -mwindows -static-libgcc -lshell32
```
