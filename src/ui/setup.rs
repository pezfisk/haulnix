//! Guided first-run setup: derive checklist steps from local detection and
//! persist completion or skipping in the configuration.

use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::thread;

use slint::{ModelRc, VecModel};

use crate::detect;

use super::*;

const FLATHUB_STEAM_URL: &str = "https://flathub.org/apps/com.valvesoftware.Steam";
const FLATPAK_STEAM_INSTALL_URI: &str =
    "flatpak+https://dl.flathub.org/repo/appstream/com.valvesoftware.Steam.flatpakref";
const STEAM_WEBSITE_URL: &str = "https://store.steampowered.com/about/";
const FLATPAK_STEAM_COMMAND: &str = "flatpak remote-add --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo && flatpak install flathub com.valvesoftware.Steam";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SetupStatus {
    Done,
    Pending,
    Warning,
}

/// Plain-data step used by the pure checklist builder and its tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SetupStepData {
    pub id: &'static str,
    pub title: String,
    pub description: String,
    pub status: SetupStatus,
    pub action_label: &'static str,
    pub secondary_label: &'static str,
    pub secondary_action: &'static str,
    pub command: String,
}

/// Distro-specific Steam installation help shown when Steam is not installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SteamInstallGuide {
    pub instructions: String,
    pub command: String,
    pub store_available: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SetupSnapshot {
    pub steam_location: Option<String>,
    pub steam_flatpak: bool,
    pub steam_running: bool,
    pub steam_installed: bool,
    pub steam_guide: Option<SteamInstallGuide>,
    pub game_name: String,
    pub game_ready: bool,
    pub game_path: Option<String>,
    pub proton_name: Option<String>,
    pub proton_major: u32,
    pub mod_state: ModState,
    pub mod_ready: bool,
    pub rendering_gl: bool,
}

fn step(
    id: &'static str,
    title: &str,
    description: impl Into<String>,
    status: SetupStatus,
    action_label: &'static str,
) -> SetupStepData {
    SetupStepData {
        id,
        title: title.to_string(),
        description: description.into(),
        status,
        action_label,
        secondary_label: "",
        secondary_action: "",
        command: String::new(),
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct OsRelease {
    id: String,
    id_like: Vec<String>,
    pretty_name: String,
}

fn parse_os_release(text: &str) -> OsRelease {
    let mut id = String::new();
    let mut id_like = String::new();
    let mut name = String::new();
    let mut pretty_name = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value
            .trim()
            .trim_matches(|ch| ch == '"' || ch == '\'')
            .to_string();
        match key.trim() {
            "ID" => id = value.to_ascii_lowercase(),
            "ID_LIKE" => id_like = value.to_ascii_lowercase(),
            "NAME" => name = value,
            "PRETTY_NAME" => pretty_name = value,
            _ => {}
        }
    }
    if pretty_name.is_empty() {
        pretty_name = if !name.is_empty() {
            name
        } else if !id.is_empty() {
            id.clone()
        } else {
            "your Linux distribution".to_string()
        };
    }
    OsRelease {
        id,
        id_like: id_like.split_whitespace().map(str::to_string).collect(),
        pretty_name,
    }
}

fn steam_install_guide_for(
    id: &str,
    id_like: &[String],
    pretty_name: &str,
    store_available: bool,
) -> SteamInstallGuide {
    let mut ids: Vec<&str> = Vec::new();
    if !id.is_empty() {
        ids.push(id);
    }
    ids.extend(id_like.iter().map(String::as_str));
    let has = |token: &str| ids.contains(&token);

    let (instructions, command) = if has("nixos") {
        (
            format!(
                "Detected {pretty_name}. Add `programs.steam.enable = true;` to configuration.nix, then rebuild with the command below. You can also use the Flatpak from Flathub."
            ),
            "sudo nixos-rebuild switch".to_string(),
        )
    } else if has("steamos") || has("holo") {
        (
            format!(
                "Steam is preinstalled on {pretty_name}. Launch Steam in Game Mode or Desktop Mode, sign in, then press Recheck. If it is missing, check your SteamOS installation."
            ),
            String::new(),
        )
    } else if has("bazzite") {
        (
            format!(
                "Steam is preinstalled on {pretty_name}. Launch it from the application menu, sign in, then press Recheck. Flatpak Steam is not recommended on Bazzite; if Steam is missing, check Bazzite's documentation or repair the image."
            ),
            String::new(),
        )
    } else if has("nobara") {
        (
            format!(
                "Steam is usually preinstalled on {pretty_name}. Launch it from the application menu, sign in, then press Recheck. If it is missing, install it with dnf:"
            ),
            "sudo dnf install steam".to_string(),
        )
    } else if has("silverblue") || has("kinoite") || has("bluefin") || has("aurora") {
        (
            format!(
                "Detected {pretty_name}. This image is immutable; install Steam as a Flatpak from Flathub using the button or command below."
            ),
            FLATPAK_STEAM_COMMAND.to_string(),
        )
    } else if has("arch")
        || has("manjaro")
        || has("endeavouros")
        || has("cachyos")
        || has("garuda")
        || has("artix")
    {
        (
            format!(
                "Detected {pretty_name}. Enable the [multilib] repository in /etc/pacman.conf first, then install Steam with pacman. You can also use the Flatpak from Flathub."
            ),
            "sudo pacman -S steam".to_string(),
        )
    } else if has("debian")
        || has("ubuntu")
        || has("linuxmint")
        || has("pop")
        || has("elementary")
        || has("zorin")
        || has("kali")
        || has("raspbian")
    {
        (
            format!(
                "Detected {pretty_name}. Install Steam with apt; on Debian steam-installer is in contrib and on Ubuntu it is in multiverse, so enable that repository first if apt cannot find it. You can also use the Flatpak from Flathub."
            ),
            "sudo dpkg --add-architecture i386 && sudo apt update && sudo apt install steam-installer"
                .to_string(),
        )
    } else if has("fedora") {
        (
            format!(
                "Detected {pretty_name}. This enables RPM Fusion (free and nonfree) and installs Steam. You can also use the Flatpak from Flathub."
            ),
            "sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm https://mirrors.rpmfusion.org/nonfree/fedora/rpmfusion-nonfree-release-$(rpm -E %fedora).noarch.rpm && sudo dnf install steam"
                .to_string(),
        )
    } else if has("opensuse")
        || has("opensuse-tumbleweed")
        || has("opensuse-leap")
        || has("suse")
        || has("sles")
        || has("sled")
    {
        (
            format!(
                "Detected {pretty_name}. Make sure the non-OSS repository is enabled (it is by default on Tumbleweed), then refresh and install Steam with zypper. You can also use the Flatpak from Flathub."
            ),
            "sudo zypper refresh && sudo zypper install steam".to_string(),
        )
    } else {
        (
            format!(
                "No one-line Steam install command is configured for {pretty_name}. Look for Steam in your distribution's package manager, or install the Steam Flatpak with the command below."
            ),
            FLATPAK_STEAM_COMMAND.to_string(),
        )
    };

    SteamInstallGuide {
        instructions,
        command,
        store_available,
    }
}

/// The GUI Flatpak software store installed on this system, if any.
fn software_store_program() -> Option<&'static str> {
    static PROGRAM: OnceLock<Option<&'static str>> = OnceLock::new();
    *PROGRAM.get_or_init(|| {
        [
            "bazaar",
            "gnome-software",
            "plasma-discover",
            "discover",
            "pamac-manager",
            "cosmic-store",
        ]
        .into_iter()
        .find(|program| crate::host::find_host_program(program).is_some())
    })
}

/// Whether a default GUI handler accepts Flathub's `flatpak+https` links.
fn has_flatpak_uri_handler() -> bool {
    [
        "x-scheme-handler/flatpak+https",
        "x-scheme-handler/appstream",
    ]
    .into_iter()
    .any(|mime| {
        let mut command = Command::new("xdg-mime");
        command.args(["query", "default", mime]);
        let mut command = crate::host::wrap(command);
        command
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .is_some_and(|output| {
                output.status.success()
                    && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
            })
    })
}

/// Whether Steam itself is installed even though no Steam library root exists
/// yet (for example a preinstalled Steam on Bazzite, SteamOS or Nobara that
/// has never been started, or a newly installed Flatpak Steam).
fn steam_client_installed() -> bool {
    ["steam", "bazzite-steam", "steam-native"]
        .into_iter()
        .any(|program| crate::host::find_host_program(program).is_some())
        || [
            "/usr/bin/steam",
            "/usr/games/steam",
            "/usr/bin/bazzite-steam",
            "/usr/share/steam/steam.sh",
        ]
        .iter()
        .any(|path| std::path::Path::new(path).is_file())
        || flatpak_steam_installed()
}

fn flatpak_steam_installed() -> bool {
    let mut paths = vec![
        std::path::PathBuf::from(
            "/var/lib/flatpak/exports/share/applications/com.valvesoftware.Steam.desktop",
        ),
        std::path::PathBuf::from("/var/lib/flatpak/exports/bin/com.valvesoftware.Steam"),
        std::path::PathBuf::from("/var/lib/flatpak/app/com.valvesoftware.Steam"),
    ];
    if let Some(home) = dirs::home_dir() {
        paths.extend([
            home.join(
                ".local/share/flatpak/exports/share/applications/com.valvesoftware.Steam.desktop",
            ),
            home.join(".local/share/flatpak/exports/bin/com.valvesoftware.Steam"),
            home.join(".var/app/com.valvesoftware.Steam"),
        ]);
    }
    paths.iter().any(|path| path.exists())
}

fn cached_steam_guide() -> SteamInstallGuide {
    static GUIDE: OnceLock<SteamInstallGuide> = OnceLock::new();
    GUIDE
        .get_or_init(|| {
            let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            let release = parse_os_release(&text);
            let store_available = software_store_program().is_some() || has_flatpak_uri_handler();
            steam_install_guide_for(
                &release.id,
                &release.id_like,
                &release.pretty_name,
                store_available,
            )
        })
        .clone()
}

pub(super) fn build_steps(snapshot: &SetupSnapshot) -> Vec<SetupStepData> {
    let steam = match &snapshot.steam_location {
        Some(location) => {
            let kind = if snapshot.steam_flatpak {
                "Flatpak"
            } else {
                "native"
            };
            let mut description = format!("Steam was found at {location} ({kind}).");
            if snapshot.steam_flatpak {
                description.push_str(
                    " When you launch, Haulnix restarts Flatpak Steam in its sandbox and waits for your login.",
                );
            }
            if snapshot.steam_running {
                description.push_str(" Steam is running.");
            } else {
                description.push_str(" Start Steam and sign in before playing.");
            }
            step("steam", "Steam", description, SetupStatus::Done, "")
        }
        None if snapshot.steam_installed => step(
            "steam",
            "Steam",
            "Steam is installed, but no Steam library was found yet. Launch Steam once (from your application menu or Game Mode), sign in, then press Recheck.",
            SetupStatus::Pending,
            "",
        ),
        None => {
            let guide = snapshot.steam_guide.clone().unwrap_or(SteamInstallGuide {
                instructions: "Install Steam (native or Flatpak), start it once and sign in, then press Recheck.".to_string(),
                command: String::new(),
                store_available: false,
            });
            let has_install = !guide.command.is_empty();
            let action_label = if !has_install {
                ""
            } else if guide.store_available {
                "Open software store"
            } else {
                "Open Flathub"
            };
            let mut steam = step(
                "steam",
                "Steam",
                format!("Steam was not found. {}", guide.instructions),
                SetupStatus::Pending,
                action_label,
            );
            if has_install {
                steam.secondary_label = "Open steampowered.com";
                steam.secondary_action = "steam-web";
            }
            steam.command = guide.command;
            steam
        }
    };

    let game = if snapshot.game_ready {
        let description = match &snapshot.game_path {
            Some(path) => format!(
                "{} is installed at {path} with its Windows build.",
                snapshot.game_name
            ),
            None => format!(
                "{} is installed with its Windows build.",
                snapshot.game_name
            ),
        };
        step("game", "Game", description, SetupStatus::Done, "")
    } else if snapshot.game_path.is_some() {
        step(
            "game",
            "Game",
            format!(
                "{} was found, but its Windows build (bin/win_x64) is missing. In Steam, open the game's Properties → Compatibility, enable Steam Play, and start the game once so Steam downloads the Windows files.",
                snapshot.game_name
            ),
            SetupStatus::Pending,
            "Open Settings",
        )
    } else {
        step(
            "game",
            "Game",
            format!(
                "{} was not found in any Steam library. Install the game through Steam, or point Haulnix at its folder in Settings.",
                snapshot.game_name
            ),
            SetupStatus::Pending,
            "Open Settings",
        )
    };

    let proton = match &snapshot.proton_name {
        Some(name) if snapshot.proton_major >= 11 => step(
            "proton",
            "Proton",
            format!(
                "{name} is selected, but Proton 11+ has known Steam IPC problems with TruckersMP. Choose a Proton 9 or 8 installation in Settings."
            ),
            SetupStatus::Warning,
            "Open Settings",
        ),
        Some(name) => step(
            "proton",
            "Proton",
            format!(
                "{name} will be used. Proton 9 or 8 is recommended for TruckersMP; you can pick another build in Settings."
            ),
            SetupStatus::Done,
            "",
        ),
        None => step(
            "proton",
            "Proton",
            "No Proton runtime was found. In Steam, open Settings → Compatibility to install Proton 9.0 (or install it from your library tools), then press Recheck.",
            SetupStatus::Pending,
            "",
        ),
    };

    let client = match snapshot.mod_state {
        ModState::UpToDate => step(
            "client",
            "TruckersMP client",
            "The official TruckersMP client files are installed and up to date.",
            SetupStatus::Done,
            "",
        ),
        ModState::UpdateAvailable => step(
            "client",
            "TruckersMP client",
            "A newer TruckersMP client is available. Update it now so you join with the version whose files match the servers.",
            SetupStatus::Pending,
            "Update client",
        ),
        ModState::Missing => step(
            "client",
            "TruckersMP client",
            "Install the official TruckersMP client files. Haulnix downloads them and verifies every file with its published checksum.",
            SetupStatus::Pending,
            "Install client",
        ),
        ModState::Checking => step(
            "client",
            "TruckersMP client",
            "Checking the installed TruckersMP client files against the official manifest…",
            SetupStatus::Pending,
            "",
        ),
        ModState::Unknown if snapshot.mod_ready => step(
            "client",
            "TruckersMP client",
            "Client files are installed, but they have not been verified yet. Verify them now to finish setup.",
            SetupStatus::Pending,
            "Verify client files",
        ),
        ModState::Unknown => step(
            "client",
            "TruckersMP client",
            "The TruckersMP client is not installed yet. Haulnix downloads the official files and verifies each checksum.",
            SetupStatus::Pending,
            "Install client",
        ),
    };

    let all_ready = [&steam, &game, &proton, &client]
        .iter()
        .all(|step| step.status == SetupStatus::Done);
    let mut ready_description = if all_ready {
        format!(
            "{} is ready for TruckersMP. Finish setup to open the dashboard and launch the game.",
            snapshot.game_name
        )
    } else {
        "Some checks on the left still need attention. Go back to finish them, or skip for now and complete them later from the dashboard.".to_string()
    };
    if snapshot.rendering_gl {
        ready_description.push_str(
            " OpenGL rendering is selected in Settings; Direct3D 11 is recommended for TruckersMP.",
        );
    }
    let ready = step(
        "ready",
        "Ready to play",
        ready_description,
        if all_ready {
            SetupStatus::Done
        } else {
            SetupStatus::Warning
        },
        "",
    );

    vec![steam, game, proton, client, ready]
}

/// The prerequisite steps, excluding the final "Ready to play" summary.
pub(super) fn prerequisite_steps(steps: &[SetupStepData]) -> &[SetupStepData] {
    let end = steps
        .iter()
        .position(|step| step.id == "ready")
        .unwrap_or(steps.len());
    &steps[..end]
}

/// The first prerequisite that is not done, or the final step when everything
/// is ready. Used when the guide is opened from the dashboard.
pub(super) fn first_incomplete_step(steps: &[SetupStepData]) -> i32 {
    prerequisite_steps(steps)
        .iter()
        .position(|step| step.status != SetupStatus::Done)
        .unwrap_or_else(|| steps.len().saturating_sub(1))
        .try_into()
        .unwrap_or(i32::MAX)
}

impl AppUi {
    /// Recompute the setup checklist from the current detection and config.
    pub(super) fn apply_setup_steps(&self) {
        let config = self.config();
        let detection = self.detection.borrow();
        let game = config.game;
        let install = config
            .game_path(game)
            .map(|path| detect::inspect_game_dir(game, path))
            .or_else(|| detection.game(game).cloned());
        let proton = match &config.proton_path {
            Some(path) => detection
                .proton_by_path(path)
                .map(|index| detection.protons[index].clone())
                .or_else(|| detect::proton_from_directory(path)),
            None => None,
        }
        .or_else(|| {
            detection
                .default_proton_index()
                .map(|index| detection.protons[index].clone())
        });

        let selected_root = detection.steam.as_ref().map(|steam| {
            install
                .as_ref()
                .map(|install| steam.root_for_path(&install.path))
                .unwrap_or_else(|| steam.root.clone())
        });
        let steam_installed = selected_root.is_none() && steam_client_installed();
        let snapshot = SetupSnapshot {
            steam_location: selected_root
                .as_ref()
                .map(|root| root.to_string_lossy().to_string()),
            steam_flatpak: selected_root
                .as_ref()
                .is_some_and(|root| detect::Steam::is_flatpak_root(root)),
            // The three-second Steam probe updates the window property without
            // re-running full detection, so read the live value here.
            steam_running: self.ui.get_steam_running(),
            steam_installed,
            steam_guide: (selected_root.is_none() && !steam_installed).then(cached_steam_guide),
            game_name: game.display_name().to_string(),
            game_ready: install
                .as_ref()
                .is_some_and(|install| install.windows_ready),
            game_path: install
                .as_ref()
                .map(|install| install.path.to_string_lossy().to_string()),
            proton_name: proton.as_ref().map(|proton| proton.name.clone()),
            proton_major: proton.as_ref().and_then(|proton| proton.major).unwrap_or(0),
            mod_state: self.mod_state.get(),
            mod_ready: self.ui.get_mod_ready(),
            rendering_gl: config.rendering == crate::model::Rendering::Gl,
        };

        let steps = build_steps(&snapshot);
        let prerequisites = prerequisite_steps(&steps);
        let checked = prerequisites
            .iter()
            .filter(|step| step.status == SetupStatus::Done)
            .count();
        let total = prerequisites.len();
        let complete = total > 0 && checked == total;
        let next_step = first_incomplete_step(&steps);

        let rows: Vec<SetupStep> = steps
            .iter()
            .map(|step| SetupStep {
                id: step.id.into(),
                title: step.title.clone().into(),
                description: step.description.clone().into(),
                status: match step.status {
                    SetupStatus::Done => super::SetupStatus::Done,
                    SetupStatus::Pending => super::SetupStatus::Pending,
                    SetupStatus::Warning => super::SetupStatus::Warning,
                },
                action_label: step.action_label.into(),
                secondary_label: step.secondary_label.into(),
                secondary_action: step.secondary_action.into(),
                command: step.command.clone().into(),
            })
            .collect();

        self.ui
            .set_setup_steps(ModelRc::from(Rc::new(VecModel::from(rows))));
        self.ui
            .set_setup_checked(i32::try_from(checked).unwrap_or(i32::MAX));
        self.ui
            .set_setup_total(i32::try_from(total).unwrap_or(i32::MAX));
        self.ui.set_setup_complete(complete);
        self.ui.set_setup_first_run(!config.onboarding_completed);
        self.setup_next_step.set(next_step);
    }

    /// Open the setup guide at the first unfinished step.
    pub(super) fn open_setup(&self) {
        self.ui.set_setup_step(self.setup_next_step.get());
        self.ui.set_page(AppPage::Setup);
    }

    pub(super) fn setup_step_action(&self, step_id: &str) {
        match step_id {
            "steam" => self.open_software_store(),
            "steam-web" => self.open_url(STEAM_WEBSITE_URL),
            "game" | "proton" => {
                self.ui.set_page(AppPage::Settings);
                self.log("Opened Settings from the setup guide");
            }
            "client" => {
                if self.shared.running.load(Ordering::SeqCst) {
                    self.log("Stop the game before installing the TruckersMP client");
                    return;
                }
                if self.shared.busy.load(Ordering::SeqCst) {
                    return;
                }
                self.begin_sync(false);
            }
            _ => {}
        }
    }

    fn open_software_store(&self) {
        self.log("Opening the Flatpak software store or Flathub");
        let tx = self.tx.clone();
        thread::spawn(move || {
            let run_uri = |target: &str| -> std::io::Result<std::process::ExitStatus> {
                let mut command = Command::new("xdg-open");
                command
                    .arg(target)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let mut command = crate::host::wrap(command);
                command.spawn()?.wait()
            };
            let run_program = |program: &str| -> std::io::Result<()> {
                let mut command = Command::new(program);
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let mut command = crate::host::wrap(command);
                command.spawn()?.wait().map(|_| ())
            };

            // Flathub's flatpak+https link asks the default GUI package
            // manager (GNOME Software, Discover, Bazaar, ...) to show Steam's
            // install page.
            if run_uri(FLATPAK_STEAM_INSTALL_URI).is_ok_and(|status| status.success()) {
                return;
            }
            if let Some(program) = software_store_program()
                && run_program(program).is_ok()
            {
                return;
            }
            if crate::portal::open_uri(FLATHUB_STEAM_URL).is_ok() {
                return;
            }
            let message = match run_uri(FLATHUB_STEAM_URL) {
                Ok(status) if status.success() => return,
                Ok(status) => format!("Opening Flathub: xdg-open exited with {status}"),
                Err(error) => format!("Opening Flathub: {error}"),
            };
            let _ = tx.send(Event::Log(message));
        });
    }

    pub(super) fn refresh_setup(&self) {
        self.refresh_local();
        self.start_background_checks();
        self.log("Refreshed setup checks");
    }

    /// Finish the guide, optionally starting the game through the normal
    /// `primary_clicked` path.
    pub(super) fn finish_setup(&self, launch: bool) {
        self.complete_setup("Setup completed");
        self.ui.set_page(AppPage::Home);
        if launch {
            self.primary_clicked();
        }
    }

    pub(super) fn skip_setup(&self) {
        if self.config().onboarding_completed {
            self.ui.set_page(AppPage::Home);
            return;
        }
        self.complete_setup("Setup guide skipped; you can reopen it from Home");
        self.ui.set_page(AppPage::Home);
    }

    fn complete_setup(&self, message: &str) {
        let changed = self.with_config_mut(|config| {
            if config.onboarding_completed {
                false
            } else {
                config.onboarding_completed = true;
                true
            }
        });
        if changed {
            self.save_config();
            self.log(message);
        }
        self.ui.set_setup_first_run(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_snapshot() -> SetupSnapshot {
        SetupSnapshot {
            steam_location: Some("/home/me/.local/share/Steam".to_string()),
            steam_flatpak: false,
            steam_running: true,
            steam_installed: false,
            steam_guide: None,
            game_name: "Euro Truck Simulator 2".to_string(),
            game_ready: true,
            game_path: Some("/games/ETS2".to_string()),
            proton_name: Some("Proton 9.0".to_string()),
            proton_major: 9,
            mod_state: ModState::UpToDate,
            mod_ready: true,
            rendering_gl: false,
        }
    }

    fn statuses(steps: &[SetupStepData]) -> Vec<SetupStatus> {
        steps.iter().map(|step| step.status).collect()
    }

    #[test]
    fn a_ready_installation_passes_every_check() {
        let steps = build_steps(&ready_snapshot());
        assert_eq!(steps.len(), 5);
        assert_eq!(
            statuses(&steps),
            vec![
                SetupStatus::Done,
                SetupStatus::Done,
                SetupStatus::Done,
                SetupStatus::Done,
                SetupStatus::Done,
            ]
        );
        let prerequisites = prerequisite_steps(&steps);
        assert_eq!(prerequisites.len(), 4);
        assert_eq!(first_incomplete_step(&steps), 4);
        assert!(steps[4].description.contains("ready for TruckersMP"));
        assert!(!steps[4].description.contains("OpenGL"));
    }

    #[test]
    fn a_fresh_machine_starts_at_steam_with_actionable_guidance() {
        let guide = SteamInstallGuide {
            instructions: "Detected Test Linux. Install Steam with apt.".to_string(),
            command: "sudo apt install steam-installer".to_string(),
            store_available: false,
        };
        let snapshot = SetupSnapshot {
            steam_location: None,
            steam_flatpak: false,
            steam_running: false,
            steam_installed: false,
            steam_guide: Some(guide),
            game_name: "Euro Truck Simulator 2".to_string(),
            game_ready: false,
            game_path: None,
            proton_name: None,
            proton_major: 0,
            mod_state: ModState::Missing,
            mod_ready: false,
            rendering_gl: false,
        };
        let steps = build_steps(&snapshot);
        assert_eq!(
            statuses(&steps),
            vec![
                SetupStatus::Pending,
                SetupStatus::Pending,
                SetupStatus::Pending,
                SetupStatus::Pending,
                SetupStatus::Warning,
            ]
        );
        assert_eq!(steps[0].action_label, "Open Flathub");
        assert_eq!(steps[0].secondary_label, "Open steampowered.com");
        assert_eq!(steps[0].secondary_action, "steam-web");
        assert_eq!(steps[0].command, "sudo apt install steam-installer");
        assert!(steps[0].description.contains("Detected Test Linux"));
        assert_eq!(steps[1].action_label, "Open Settings");
        assert!(
            steps[1]
                .description
                .contains("not found in any Steam library")
        );
        assert_eq!(steps[2].action_label, "");
        assert!(steps[2].description.contains("No Proton runtime"));
        assert_eq!(steps[3].action_label, "Install client");
        assert_eq!(first_incomplete_step(&steps), 0);
        assert!(steps[4].description.contains("still need attention"));
    }

    #[test]
    fn missing_windows_build_explains_steam_play() {
        let snapshot = SetupSnapshot {
            steam_location: Some("/steam".to_string()),
            steam_flatpak: false,
            steam_running: false,
            steam_installed: false,
            steam_guide: None,
            game_name: "American Truck Simulator".to_string(),
            game_ready: false,
            game_path: Some("/games/ATS".to_string()),
            proton_name: Some("Proton 8.0".to_string()),
            proton_major: 8,
            mod_state: ModState::UpToDate,
            mod_ready: true,
            rendering_gl: false,
        };
        let steps = build_steps(&snapshot);
        assert_eq!(steps[1].status, SetupStatus::Pending);
        assert!(steps[1].description.contains("bin/win_x64"));
        assert!(steps[1].description.contains("Steam Play"));
        assert!(steps[0].description.contains("Start Steam"));
        assert_eq!(first_incomplete_step(&steps), 1);
    }

    #[test]
    fn flatpak_and_warning_states_are_surfaced() {
        let mut snapshot = ready_snapshot();
        snapshot.steam_flatpak = true;
        snapshot.steam_running = false;
        snapshot.proton_major = 11;
        snapshot.rendering_gl = true;
        let steps = build_steps(&snapshot);
        assert!(steps[0].description.contains("Flatpak Steam"));
        assert!(steps[0].description.contains("waits for your login"));
        assert_eq!(steps[2].status, SetupStatus::Warning);
        assert_eq!(steps[2].action_label, "Open Settings");
        assert!(steps[2].description.contains("IPC problems"));
        assert!(steps[4].description.contains("OpenGL"));
        assert_eq!(first_incomplete_step(&steps), 2);
    }

    #[test]
    fn client_states_map_to_expected_actions() {
        let mut snapshot = ready_snapshot();
        snapshot.mod_state = ModState::UpdateAvailable;
        let steps = build_steps(&snapshot);
        assert_eq!(steps[3].action_label, "Update client");
        assert_eq!(steps[3].status, SetupStatus::Pending);

        snapshot.mod_state = ModState::Checking;
        let steps = build_steps(&snapshot);
        assert_eq!(steps[3].action_label, "");
        assert!(steps[3].description.contains("Checking"));

        snapshot.mod_state = ModState::Unknown;
        snapshot.mod_ready = true;
        let steps = build_steps(&snapshot);
        assert_eq!(steps[3].action_label, "Verify client files");

        snapshot.mod_ready = false;
        let steps = build_steps(&snapshot);
        assert_eq!(steps[3].action_label, "Install client");
    }

    #[test]
    fn first_incomplete_skips_finished_prerequisites() {
        let mut snapshot = ready_snapshot();
        snapshot.mod_state = ModState::Missing;
        snapshot.mod_ready = false;
        let steps = build_steps(&snapshot);
        assert_eq!(first_incomplete_step(&steps), 3);
    }

    #[test]
    fn parses_os_release_fields() {
        let release = parse_os_release(
            "NAME=\"Fedora Linux\"\nPRETTY_NAME=\"Fedora Linux 42 (Workstation Edition)\"\nID=fedora\nID_LIKE=\"fedora rhel\"\n",
        );
        assert_eq!(release.id, "fedora");
        assert_eq!(release.id_like, vec!["fedora", "rhel"]);
        assert_eq!(release.pretty_name, "Fedora Linux 42 (Workstation Edition)");
    }

    #[test]
    fn per_distro_steam_commands_cover_the_common_package_managers() {
        let ubuntu = steam_install_guide_for("ubuntu", &["debian".into()], "Ubuntu 24.04", false);
        assert!(ubuntu.command.contains("apt install steam-installer"));
        assert!(ubuntu.instructions.contains("multiverse"));

        let arch = steam_install_guide_for("endeavouros", &["arch".into()], "EndeavourOS", false);
        assert_eq!(arch.command, "sudo pacman -S steam");
        assert!(arch.instructions.contains("[multilib]"));

        let fedora = steam_install_guide_for("fedora", &[], "Fedora Linux 42", false);
        assert!(
            fedora
                .command
                .contains("rpmfusion-nonfree-release-$(rpm -E %fedora).noarch.rpm")
        );
        assert!(fedora.command.ends_with("&& sudo dnf install steam"));

        let opensuse = steam_install_guide_for(
            "opensuse-tumbleweed",
            &["opensuse".into()],
            "openSUSE",
            false,
        );
        assert_eq!(
            opensuse.command,
            "sudo zypper refresh && sudo zypper install steam"
        );

        let nixos = steam_install_guide_for("nixos", &[], "NixOS", false);
        assert_eq!(nixos.command, "sudo nixos-rebuild switch");
        assert!(nixos.instructions.contains("programs.steam.enable = true;"));
    }

    #[test]
    fn unsupported_distros_fall_back_to_packages_and_flatpak() {
        let guide = steam_install_guide_for("exampleos", &[], "ExampleOS", false);
        assert!(guide.instructions.contains("ExampleOS"));
        assert!(guide.instructions.contains("package manager"));
        assert!(
            guide
                .command
                .starts_with("flatpak remote-add --if-not-exists flathub")
        );
        assert!(
            guide
                .command
                .ends_with("flatpak install flathub com.valvesoftware.Steam")
        );
    }

    #[test]
    fn preinstalled_steam_distros_do_not_get_an_install_command() {
        let steamos = steam_install_guide_for("steamos", &["arch".into()], "SteamOS", true);
        assert!(steamos.command.is_empty());
        assert!(steamos.instructions.contains("preinstalled"));
        assert!(!steamos.instructions.contains("pacman"));

        let bazzite = steam_install_guide_for("bazzite", &["fedora".into()], "Bazzite", true);
        assert!(bazzite.command.is_empty());
        assert!(bazzite.instructions.contains("preinstalled"));
        assert!(!bazzite.instructions.contains("Flatpak command"));

        let nobara = steam_install_guide_for("nobara", &["fedora".into()], "Nobara", true);
        assert_eq!(nobara.command, "sudo dnf install steam");
        assert!(nobara.instructions.contains("preinstalled"));
    }

    #[test]
    fn installed_steam_without_a_library_is_not_treated_as_missing() {
        let snapshot = SetupSnapshot {
            steam_location: None,
            steam_flatpak: false,
            steam_running: false,
            steam_installed: true,
            steam_guide: None,
            game_name: "Euro Truck Simulator 2".to_string(),
            game_ready: false,
            game_path: None,
            proton_name: None,
            proton_major: 0,
            mod_state: ModState::Missing,
            mod_ready: false,
            rendering_gl: false,
        };
        let steps = build_steps(&snapshot);
        assert_eq!(steps[0].status, SetupStatus::Pending);
        assert!(steps[0].description.contains("Steam is installed"));
        assert!(steps[0].description.contains("Launch Steam"));
        assert_eq!(steps[0].action_label, "");
        assert_eq!(steps[0].secondary_label, "");
        assert!(steps[0].command.is_empty());
    }

    #[test]
    fn flathub_install_uses_the_gui_package_manager_uri() {
        assert_eq!(
            FLATPAK_STEAM_INSTALL_URI,
            "flatpak+https://dl.flathub.org/repo/appstream/com.valvesoftware.Steam.flatpakref"
        );
    }

    #[test]
    fn steam_step_offers_the_store_when_available() {
        let guide = SteamInstallGuide {
            instructions: "Detected Ubuntu.".to_string(),
            command: "sudo apt install steam-installer".to_string(),
            store_available: true,
        };
        let snapshot = SetupSnapshot {
            steam_location: None,
            steam_flatpak: false,
            steam_running: false,
            steam_installed: false,
            steam_guide: Some(guide),
            game_name: "Euro Truck Simulator 2".to_string(),
            game_ready: false,
            game_path: None,
            proton_name: None,
            proton_major: 0,
            mod_state: ModState::Missing,
            mod_ready: false,
            rendering_gl: false,
        };
        let steps = build_steps(&snapshot);
        assert_eq!(steps[0].action_label, "Open software store");
        assert_eq!(steps[0].secondary_label, "Open steampowered.com");
    }
}
