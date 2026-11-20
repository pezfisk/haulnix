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
writes fatal errors to both a message box and
`%TEMP%\truckersmp-linux-injector.log`.

Build manually:

```bash
x86_64-w64-mingw32-gcc inject.c -o truckersmp-inject.exe \
  -O2 -municode -mwindows -static-libgcc -lshell32
```
