use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=ui/app.slint");
    println!("cargo:rerun-if-changed=injector/inject.c");
    println!("cargo:rerun-if-env-changed=MINGW_CC");
    println!("cargo:rerun-if-env-changed=TMP_INJECTOR_EXE");

    slint_build::compile("ui/app.slint").expect("failed to compile ui/app.slint");
    build_injector();
}

/// Build (or locate) the tiny Windows injector that starts ETS2/ATS and loads
/// the TruckersMP core DLL into the suspended game process.
fn build_injector() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let out_exe = out_dir.join("truckersmp-inject.exe");

    // Escape hatch for packagers: provide a prebuilt Windows executable.
    if let Ok(prebuilt) = env::var("TMP_INJECTOR_EXE") {
        let prebuilt = Path::new(&prebuilt);
        fs::copy(prebuilt, &out_exe).unwrap_or_else(|e| {
            panic!(
                "TMP_INJECTOR_EXE is set to {} but it could not be copied: {e}",
                prebuilt.display()
            )
        });
        println!("cargo:rustc-env=TMP_INJECTOR_EXE={}", out_exe.display());
        return;
    }

    let compiler = env::var("MINGW_CC").unwrap_or_else(|_| "x86_64-w64-mingw32-gcc".to_string());
    let extra_ldflags = env::var("MINGW_LDFLAGS").unwrap_or_default();
    let mut command = Command::new(&compiler);
    command
        .arg("injector/inject.c")
        .arg("-o")
        .arg(&out_exe)
        .args([
            "-O2",
            "-municode",
            "-mwindows",
            "-Wall",
            "-Wextra",
            "-Wno-cast-function-type",
            "-static-libgcc",
            "-lshell32",
            "-Wl,--no-insert-timestamp",
        ]);
    if !extra_ldflags.trim().is_empty() {
        for flag in extra_ldflags.split_whitespace() {
            command.arg(flag);
        }
    }
    let status = command.status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-env=TMP_INJECTOR_EXE={}", out_exe.display());
        }
        Ok(s) => panic!("{compiler} failed with status {s}"),
        Err(e) => panic!(
            "Could not build the Windows injector with {compiler}: {e}\n\n\
             Install a MinGW-w64 cross compiler (x86_64-w64-mingw32-gcc) or set\n\
             MINGW_CC to the compiler's path. On NixOS, run the project from its\n\
             provided development shell (`nix develop`)."
        ),
    }
}
