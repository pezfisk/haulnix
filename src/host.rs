//! Running commands outside a Flatpak sandbox.
//!
//! A Flatpak build of the launcher cannot start Proton, `flatpak` or
//! `xdg-open` itself: those live on the host, and a process started inside the
//! sandbox cannot reach the host Steam client's IPC. `flatpak-spawn --host`
//! runs a command through the Flatpak portal instead. Outside Flatpak the
//! commands are left untouched.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Written by Flatpak into every application sandbox.
const FLATPAK_INFO: &str = "/.flatpak-info";

/// Whether the launcher is running inside a Flatpak sandbox.
pub fn is_flatpak() -> bool {
    Path::new(FLATPAK_INFO).exists()
}

/// Move a prepared command to the host when running inside Flatpak.
///
/// `flatpak-spawn --host` starts the command with the host session's
/// environment, so only the variables this command explicitly sets are
/// forwarded. Removed variables are unset with `env -u`, because an empty
/// `LD_LIBRARY_PATH` or `PYTHONPATH` would mean the working directory.
/// Standard input/output settings are not carried over: set them on the
/// returned command.
pub fn wrap(command: Command) -> Command {
    if is_flatpak() {
        host_command(command)
    } else {
        command
    }
}

/// Build the equivalent `flatpak-spawn --host` command. Kept separate from
/// [`wrap`] so the argument construction is testable without a Flatpak
/// sandbox.
fn host_command(command: Command) -> Command {
    let mut host = Command::new("flatpak-spawn");
    host.arg("--host");

    if let Some(directory) = command.get_current_dir() {
        let mut option = OsString::from("--directory=");
        option.push(directory);
        host.arg(option);
    }

    let mut removed = Vec::new();
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => {
                let mut option = OsString::from("--env=");
                option.push(name);
                option.push("=");
                option.push(value);
                host.arg(option);
            }
            None => removed.push(name),
        }
    }

    host.arg("--");
    if !removed.is_empty() {
        host.arg("env");
        for name in removed {
            host.arg("-u").arg(name);
        }
        host.arg("--");
    }
    host.arg(command.get_program());
    host.args(command.get_args());
    host
}

/// Find an executable on the host, not inside the Flatpak sandbox. The sandbox
/// PATH is not the host PATH, so the portal is asked when running in Flatpak.
pub fn find_host_program(name: &str) -> Option<PathBuf> {
    if is_flatpak() {
        let output = Command::new("flatpak-spawn")
            .args(["--host", "--", "sh", "-c", "command -v \"$1\"", "sh", name])
            .output()
            .ok()?;
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return (output.status.success() && !path.is_empty()).then(|| PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| {
            use std::os::unix::fs::PermissionsExt;
            candidate.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

#[cfg(test)]
mod tests {
    use super::host_command;
    use std::process::Command;

    fn arguments(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn wraps_program_working_directory_and_arguments() {
        let mut command = Command::new("proton");
        command.args(["run", "game.exe"]).current_dir("/games/ets2");

        let host = host_command(command);

        assert_eq!(host.get_program(), "flatpak-spawn");
        let arguments = arguments(&host);
        assert_eq!(arguments[0], "--host");
        assert!(arguments.contains(&"--directory=/games/ets2".to_string()));
        let separator = arguments
            .iter()
            .position(|argument| argument == "--")
            .expect("command separator");
        assert_eq!(&arguments[separator + 1..], ["proton", "run", "game.exe"]);
    }

    #[test]
    fn forwards_set_variables_and_unsets_removed_ones() {
        let mut command = Command::new("proton");
        command.env("SteamAppId", "227300");
        command.env("WINEDLLOVERRIDES", "d3dcompiler_47=n,b");
        command.env_remove("LD_PRELOAD");

        let host = host_command(command);

        let arguments = arguments(&host);
        assert!(arguments.contains(&"--env=SteamAppId=227300".to_string()));
        assert!(arguments.contains(&"--env=WINEDLLOVERRIDES=d3dcompiler_47=n,b".to_string()));
        assert!(
            !arguments
                .iter()
                .any(|argument| argument.starts_with("--env=LD_PRELOAD"))
        );
        let separator = arguments
            .iter()
            .position(|argument| argument == "--")
            .expect("command separator");
        assert_eq!(
            &arguments[separator + 1..separator + 5],
            ["env", "-u", "LD_PRELOAD", "--"]
        );
        assert_eq!(arguments[separator + 5], "proton");
    }

    #[test]
    fn omits_the_working_directory_when_unset() {
        let host = host_command(Command::new("flatpak"));

        let arguments = arguments(&host);
        assert!(
            !arguments
                .iter()
                .any(|argument| argument.starts_with("--directory="))
        );
    }
}
