use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use slint::{ModelRc, VecModel};
use std::sync::atomic::Ordering;

use crate::config::{AppPaths, Config};
use crate::detect;
use crate::model::Game;
use crate::mods;
use crate::tmp;
use crate::util;

use super::*;

pub(super) const PREFIX_MISSING_NOTICE: &str = "The Proton prefix does not exist yet. Run the game once through Steam, or set a game mod directory in Settings.";

/// The game installation to show: a configured path wins over detection.
pub(super) fn detected_install(
    config: &Config,
    detection: &detect::Detection,
    game: Game,
) -> Option<detect::GameInstall> {
    config
        .game_path(game)
        .map(|path| detect::inspect_game_dir(game, path))
        .or_else(|| detection.game(game).cloned())
}

/// The Steam root that belongs to the selected game installation.
pub(super) fn selected_steam_root(
    detection: &detect::Detection,
    install: Option<&detect::GameInstall>,
) -> Option<PathBuf> {
    detection.steam.as_ref().map(|steam| {
        install
            .map(|install| steam.root_for_path(&install.path))
            .unwrap_or_else(|| steam.root.clone())
    })
}

/// Resolve the Proton build to show and its index in the detected list.
pub(super) fn configured_proton(
    config: &Config,
    detection: &detect::Detection,
) -> (Option<usize>, Option<detect::Proton>) {
    let (proton_index, proton) = match config.proton_path.as_ref() {
        Some(path) => match detection.proton_by_path(path) {
            Some(index) => (Some(index), Some(detection.protons[index].clone())),
            // Match `runtime::resolve`: a configured Proton outside the
            // detected list is still valid and must be shown instead of
            // silently falling back to the default.
            None => (None, detect::proton_from_directory(path)),
        },
        None => (None, None),
    };
    let Some(proton) = proton else {
        let index = detection.default_proton_index();
        return (index, index.map(|index| detection.protons[index].clone()));
    };
    (proton_index, Some(proton))
}
/// The effective prefix: configured, then the Steam library's, then the
/// launcher's own default location.
fn effective_prefix(
    config: &Config,
    detection: &detect::Detection,
    install: Option<&detect::GameInstall>,
    game: Game,
    paths: &AppPaths,
) -> PathBuf {
    config
        .prefix_path
        .clone()
        .or_else(|| detection.steam_prefix_for(game, install.map(|install| install.path.as_path())))
        .unwrap_or_else(|| {
            paths
                .data_dir
                .join("prefix")
                .join(game.app_id().to_string())
        })
}

impl AppUi {
    pub(super) fn config(&self) -> Arc<Config> {
        lock(&self.shared.config).clone()
    }

    /// Update the shared config in place, cloning it only when a snapshot
    /// returned by `config` is still alive.
    pub(super) fn with_config_mut<R>(&self, update: impl FnOnce(&mut Config) -> R) -> R {
        let mut guard = lock(&self.shared.config);
        update(Arc::make_mut(&mut guard))
    }

    pub(super) fn save_config(&self) {
        let config = self.config();
        if let Err(error) = config.save(&self.shared.paths.config_file) {
            self.log(format!("Could not save settings: {error:#}"));
        }
    }

    pub(super) fn log(&self, message: impl AsRef<str>) {
        util::log_line(&self.shared.paths, message.as_ref());
        self.append_activity(message.as_ref());
    }

    pub(super) fn append_activity(&self, message: &str) {
        let mut text = self.activity.borrow_mut();
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("{}  {}", util::timestamp(), message));
        if text.len() > 140_000 {
            let mut start = text.len() - 100_000;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            if let Some(newline) = text[start..].find('\n') {
                start += newline + 1;
            }
            text.replace_range(..start, "");
        }
        self.ui.set_activity(text.as_str().into());
    }

    pub(super) fn clear_activity(&self) {
        self.activity.borrow_mut().clear();
        self.ui.set_activity("".into());
    }

    pub(super) fn refresh_local(&self) {
        self.clear_status_override();
        let detection = detect::detect();
        let config = self.config();
        let paths = &self.shared.paths;
        let game = config.game;

        let install = detected_install(&config, &detection, game);
        let (proton_index, proton) = configured_proton(&config, &detection);
        let prefix = effective_prefix(&config, &detection, install.as_ref(), game, paths);
        let mod_dir = config.mod_dir(paths);

        self.sync_mod_dir(game, &mod_dir);
        self.apply_game_identity(game, install.as_ref(), proton.as_ref(), &prefix, &detection);
        self.refresh_mod_state_ui();
        self.apply_proton_rows(&detection, proton_index);
        self.apply_local_settings(&config, game, install.as_ref(), &mod_dir);
        let (game_mod_dir, game_version) =
            self.apply_mods(&config, game, install.as_ref(), &prefix);
        self.apply_diagnostics(DiagnosticsSnapshot {
            config: &config,
            detection: &detection,
            install: install.as_ref(),
            proton: proton.as_ref(),
            prefix: &prefix,
            mod_dir: &mod_dir,
            game_mod_dir: &game_mod_dir,
            game_version: game_version.as_deref(),
        });
        self.game_version.replace(game_version);
        self.apply_remote_info(game);

        self.detection.replace(detection);
        self.refresh_status();
    }

    /// Forget which game/directory the mod state described. The next
    /// `sync_mod_dir` call treats the state as unknown instead of reusing a
    /// result from a different installation.
    pub(super) fn reset_mod_identity(&self) {
        self.mod_game.set(None);
        self.mod_dir.replace(None);
    }

    /// Remember which game and directory the mod state belongs to and treat a
    /// missing core file as "not installed" without losing a known update
    /// state. Tracking the directory as well as the game prevents a stale
    /// `UpToDate` from surviving a mod-directory change.
    fn sync_mod_dir(&self, game: Game, mod_dir: &Path) {
        let core_present = tmp::local_mod_present(mod_dir, game);
        let same_target =
            self.mod_game.get() == Some(game) && self.mod_dir.borrow().as_deref() == Some(mod_dir);
        if !same_target {
            self.mod_game.set(Some(game));
            self.mod_dir.replace(Some(mod_dir.to_path_buf()));
            self.mod_state.set(if core_present {
                ModState::Unknown
            } else {
                ModState::Missing
            });
        } else if !core_present {
            self.mod_state.set(ModState::Missing);
        }
    }

    /// Apply the window's game, Proton and Steam properties.
    fn apply_game_identity(
        &self,
        game: Game,
        install: Option<&detect::GameInstall>,
        proton: Option<&detect::Proton>,
        prefix: &Path,
        detection: &detect::Detection,
    ) {
        self.ui.set_game(game_kind(game));
        self.ui.set_game_short(game.short_name().into());
        self.ui.set_game_name(game.display_name().into());
        self.ui.set_game_ready(
            install
                .as_ref()
                .map(|install| install.windows_ready)
                .unwrap_or(false),
        );

        let proton_name = proton
            .as_ref()
            .map(|proton| proton.name.clone())
            .unwrap_or_else(|| "Not detected".to_string());
        self.ui.set_proton_name(proton_name.into());
        self.ui.set_proton_found(proton.is_some());
        self.ui
            .set_effective_prefix(prefix.to_string_lossy().to_string().into());
        self.ui.set_steam_running(detection.steam_running);
        // Flatpak Steam is started by the launcher itself, so a closed Steam
        // client must not block Play.
        self.ui.set_steam_can_start(
            selected_steam_root(detection, install)
                .is_some_and(|root| detect::Steam::is_flatpak_root(&root)),
        );
    }

    /// Fill the Proton picker and its selected index.
    fn apply_proton_rows(&self, detection: &detect::Detection, proton_index: Option<usize>) {
        let proton_rows: Vec<ProtonInfo> = detection
            .protons
            .iter()
            .enumerate()
            .map(|(index, proton)| ProtonInfo {
                name: proton.name.clone().into(),
                detail: format!("{} · {}", proton.version, proton.directory.display()).into(),
                recommended: Some(index) == detection.default_proton_index(),
            })
            .collect();
        self.ui
            .set_protons(ModelRc::from(Rc::new(VecModel::from(proton_rows))));
        self.ui
            .set_proton_index(proton_index.map(|index| index as i32).unwrap_or(-1));
    }

    /// Fill the editable settings fields with the current effective values.
    fn apply_local_settings(
        &self,
        config: &Config,
        game: Game,
        install: Option<&detect::GameInstall>,
        mod_dir: &Path,
    ) {
        let game_path_override = config.game_path(game).is_some();
        let game_path_display = install
            .as_ref()
            .map(|install| install.path.to_string_lossy().to_string())
            .unwrap_or_default();
        // Remember what was filled in automatically so `save_settings` can
        // tell an explicit user edit from an untouched detected path.
        self.settings_game_path_auto.replace(if game_path_override {
            None
        } else {
            Some(game_path_display.clone())
        });
        self.ui.set_settings_game_path(game_path_display.into());
        self.ui.set_game_path_is_auto(!game_path_override);
        self.ui.set_settings_prefix(
            config
                .prefix_path
                .as_ref()
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_default()
                .into(),
        );
        self.ui.set_settings_mod_dir(
            config
                .mod_dir
                .as_ref()
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_default()
                .into(),
        );
        self.ui
            .set_effective_mod_dir(mod_dir.to_string_lossy().to_string().into());
        self.ui.set_settings_game_mod_dir(
            config
                .game_mods_dir(game)
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_default()
                .into(),
        );
        self.ui
            .set_settings_extra_args(config.extra_args.clone().into());
        self.ui.set_settings_companion_app(
            config
                .companion_app
                .as_ref()
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_default()
                .into(),
        );
        self.ui
            .set_settings_companion_wait(config.companion_wait.to_string().into());
        self.ui.set_rendering_index(config.rendering.index());
        self.ui.set_overlay_enabled(config.enable_overlay);
        self.ui.set_gamemode_enabled(config.gamemode);
        self.ui.set_mangohud_enabled(config.mangohud);
        self.ui
            .set_gamemode_available(crate::launch::gamemode_available());
        self.ui
            .set_mangohud_available(crate::launch::mangohud_available());
    }

    /// Resolve the effective Proton prefix for the current game.
    pub(super) fn current_prefix(&self) -> PathBuf {
        let detection = self.detection.borrow();
        let config = self.config();
        let game = config.game;
        let install = detected_install(&config, &detection, game);
        effective_prefix(
            &config,
            &detection,
            install.as_ref(),
            game,
            &self.shared.paths,
        )
    }

    /// Resolve the game mod folder from the same detection data the rest of
    /// the window uses. Used by the install/uninstall actions.
    pub(super) fn mods_location(&self) -> mods::Location {
        let detection = self.detection.borrow();
        let config = self.config();
        let game = config.game;
        let install = detected_install(&config, &detection, game);
        let prefix = effective_prefix(
            &config,
            &detection,
            install.as_ref(),
            game,
            &self.shared.paths,
        );
        mods::resolve(
            &config,
            game,
            &prefix,
            install.as_ref().map(|install| install.path.as_path()),
        )
    }

    /// Fill the Mods page from the installed manifest. Returns the effective
    /// game mod directory and the game version for the diagnostics summary.
    fn apply_mods(
        &self,
        config: &Config,
        game: Game,
        install: Option<&detect::GameInstall>,
        prefix: &Path,
    ) -> (PathBuf, Option<String>) {
        let location = mods::resolve(
            config,
            game,
            prefix,
            install.map(|install| install.path.as_path()),
        );
        let available = location.available();
        let mod_dir = location.mod_dir;
        let game_version = location.game_version;
        let rows: Vec<ModInfo> = mods::list(&mod_dir, game_version.as_deref())
            .into_iter()
            .map(|row| {
                let (tone, detail) = mod_row(&row);
                ModInfo {
                    id: row.id.into(),
                    title: row.title.into(),
                    version: if row.version.trim().is_empty() {
                        "unknown".into()
                    } else {
                        row.version.into()
                    },
                    author: if row.author.trim().is_empty() {
                        "Unknown author".into()
                    } else {
                        row.author.into()
                    },
                    detail: detail.into(),
                    files: i32::try_from(row.file_count).unwrap_or(i32::MAX),
                    tone,
                }
            })
            .collect();
        self.ui
            .set_mods(ModelRc::from(Rc::new(VecModel::from(rows))));
        let shown_dir = mod_dir.to_string_lossy().to_string();
        self.ui.set_mod_dir(shown_dir.clone().into());
        self.ui.set_effective_game_mod_dir(shown_dir.into());
        if !available {
            self.ui.set_mod_notice(PREFIX_MISSING_NOTICE.into());
        } else if self.ui.get_mod_notice().as_str() == PREFIX_MISSING_NOTICE {
            // The prefix appeared after the warning was shown.
            self.ui.set_mod_notice("".into());
        }
        (mod_dir, game_version)
    }

    /// Rebuild the diagnostics summary after a live state change such as Steam
    /// starting or stopping.
    pub(super) fn refresh_diagnostics(&self) {
        let config = self.config();
        let detection = self.detection.borrow();
        let game = config.game;
        let install = detected_install(&config, &detection, game);
        let (_, proton) = configured_proton(&config, &detection);
        let prefix = effective_prefix(
            &config,
            &detection,
            install.as_ref(),
            game,
            &self.shared.paths,
        );
        let location = mods::resolve(
            &config,
            game,
            &prefix,
            install.as_ref().map(|install| install.path.as_path()),
        );
        let mod_dir = config.mod_dir(&self.shared.paths);
        self.apply_diagnostics(DiagnosticsSnapshot {
            config: &config,
            detection: &detection,
            install: install.as_ref(),
            proton: proton.as_ref(),
            prefix: &prefix,
            mod_dir: &mod_dir,
            game_mod_dir: &location.mod_dir,
            game_version: location.game_version.as_deref(),
        });
        self.game_version.replace(location.game_version);
    }

    /// Build the plain-text summary copied by the Settings troubleshooting
    /// panel. It contains local paths and settings only, never account data.
    fn apply_diagnostics(&self, snapshot: DiagnosticsSnapshot<'_>) {
        let DiagnosticsSnapshot {
            config,
            detection,
            install,
            proton,
            prefix,
            mod_dir,
            game_mod_dir,
            game_version,
        } = snapshot;
        let mut text = String::new();
        let _ = writeln!(text, "Haulnix {} (unofficial)", env!("CARGO_PKG_VERSION"));
        let _ = writeln!(
            text,
            "System: {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let _ = writeln!(
            text,
            "Sandbox: {}",
            if crate::host::is_flatpak() {
                "Flatpak"
            } else {
                "native"
            }
        );
        let _ = writeln!(
            text,
            "Data directory: {}",
            self.shared.paths.data_dir.display()
        );
        let _ = writeln!(
            text,
            "Configuration: {}",
            self.shared.paths.config_file.display()
        );
        let _ = writeln!(text, "Log: {}", self.shared.paths.log_file.display());
        let _ = writeln!(text, "Game: {}", config.game.display_name());
        let _ = writeln!(
            text,
            "Game directory: {}",
            install
                .map(|install| install.path.display().to_string())
                .unwrap_or_else(|| "not found".to_string())
        );
        let _ = writeln!(
            text,
            "Windows game build: {}",
            if install.is_some_and(|install| install.windows_ready) {
                "yes"
            } else {
                "no"
            }
        );
        let _ = writeln!(
            text,
            "Game version: {}",
            game_version.unwrap_or("not detected")
        );
        let steam = selected_steam_root(detection, install).map(|root| {
            format!(
                "{} ({}, {})",
                root.display(),
                if detect::Steam::is_flatpak_root(&root) {
                    "Flatpak"
                } else {
                    "native"
                },
                if self.ui.get_steam_running() {
                    "running"
                } else {
                    "not running"
                }
            )
        });
        let _ = writeln!(
            text,
            "Steam: {}",
            steam.unwrap_or_else(|| "not found".to_string())
        );
        let _ = writeln!(
            text,
            "Proton: {}",
            proton
                .map(|proton| format!("{} ({})", proton.name, proton.version))
                .unwrap_or_else(|| "not detected".to_string())
        );
        let _ = writeln!(text, "Proton prefix: {}", prefix.display());
        let _ = writeln!(text, "Rendering: {}", config.rendering.label());
        let _ = writeln!(
            text,
            "Steam overlay: {}",
            if config.enable_overlay {
                "enabled"
            } else {
                "disabled"
            }
        );
        let _ = writeln!(
            text,
            "Extra arguments: {}",
            if config.extra_args.trim().is_empty() {
                "none"
            } else {
                config.extra_args.trim()
            }
        );
        let _ = writeln!(
            text,
            "GameMode: {} (gamemoderun {})",
            if config.gamemode {
                "enabled"
            } else {
                "disabled"
            },
            if self.ui.get_gamemode_available() {
                "installed"
            } else {
                "missing"
            }
        );
        let _ = writeln!(
            text,
            "MangoHud: {} (mangohud {})",
            if config.mangohud {
                "enabled"
            } else {
                "disabled"
            },
            if self.ui.get_mangohud_available() {
                "installed"
            } else {
                "missing"
            }
        );
        let _ = writeln!(
            text,
            "Companion app: {}",
            config
                .companion_app
                .as_ref()
                .map(|path| format!("{} (wait {}s)", path.display(), config.companion_wait))
                .unwrap_or_else(|| "none".to_string())
        );
        let _ = writeln!(text, "TruckersMP client directory: {}", mod_dir.display());
        let _ = writeln!(text, "Game mod directory: {}", game_mod_dir.display());
        self.ui.set_diagnostics_text(text.into());
    }

    /// Show the cached remote client version (the fetch itself is async).
    fn apply_remote_info(&self, game: Game) {
        if let Some(info) = self.remote.borrow().as_ref() {
            self.ui.set_client_version(info.name.clone().into());
            self.ui
                .set_supported_version(info.supported_version(game).to_string().into());
            self.ui.set_version_known(true);
        } else {
            self.ui.set_version_known(false);
        }
    }

    pub(super) fn refresh_status(&self) {
        let busy = self.shared.busy.load(Ordering::SeqCst);
        let running = self.shared.running.load(Ordering::SeqCst);
        let game_ready = self.ui.get_game_ready();
        let proton_found = self.ui.get_proton_found();
        let steam_running = self.ui.get_steam_running();
        let config = self.config();
        let proton_major = self.current_proton_major();

        self.ui.set_notice(
            self.status_notices(
                &config,
                game_ready,
                proton_found,
                proton_major,
                steam_running,
            )
            .into(),
        );

        let (label, enabled, status, play_ready) = self.primary_state(busy, running, proton_found);

        if !busy {
            let status = self.status_override.borrow().clone().unwrap_or(status);
            self.ui.set_status_line(status.into());
            if !running {
                self.ui.set_progress(-1.0);
            }
        }
        self.ui.set_primary_label(label.into());
        self.ui.set_primary_enabled(enabled);
        self.ui.set_play_ready(play_ready);
        self.ui.set_busy(busy);
        self.ui.set_running(running);
        self.apply_setup_steps();
    }

    fn current_proton_major(&self) -> u32 {
        let proton_index = self.ui.get_proton_index();
        if proton_index < 0 {
            return 0;
        }
        self.detection
            .borrow()
            .protons
            .get(proton_index as usize)
            .and_then(|proton| proton.major)
            .unwrap_or(0)
    }

    /// Collect the advisory lines shown under the launch block.
    fn status_notices(
        &self,
        config: &Config,
        game_ready: bool,
        proton_found: bool,
        proton_major: u32,
        steam_running: bool,
    ) -> String {
        let mut notices: Vec<String> = Vec::new();
        if self.detection.borrow().steam.is_none() {
            notices.push("Steam was not found. Install Steam and start it once.".into());
        }
        if !game_ready {
            notices.push(
                "The Windows build of the game is missing. Enable Steam Play/Proton for the game in Steam once."
                    .into(),
            );
        }
        if !proton_found && game_ready {
            notices.push("No Proton runtime was found. Install Proton 9.0 through Steam.".into());
        }
        if proton_major >= 11 {
            notices.push(
                "Proton 11+ has known Steam IPC problems with TruckersMP; Proton 9 or 8 is recommended."
                    .into(),
            );
        }
        if !steam_running && game_ready && !self.ui.get_steam_can_start() {
            notices.push("Steam is not running. Start Steam and sign in before launching.".into());
        }
        if config.rendering == crate::model::Rendering::Gl {
            notices.push(
                "OpenGL can fail with the current TruckersMP client; Direct3D 11 is recommended."
                    .into(),
            );
        }
        if self.mod_state.get() == ModState::UpdateAvailable {
            notices.push("A newer TruckersMP client is available.".into());
        }
        if let Some(installed) = self.game_version.borrow().as_deref()
            && let Some(info) = self.remote.borrow().as_ref()
            && let Some(notice) =
                version_notice(config.game, installed, info.supported_version(config.game))
        {
            notices.push(notice);
        }
        notices.join("   ·   ")
    }

    /// The primary button label, its enabled state, the status line and
    /// whether Play is ready to start the game.
    fn primary_state(
        &self,
        busy: bool,
        running: bool,
        proton_found: bool,
    ) -> (&'static str, bool, String, bool) {
        if running {
            return ("Stop game", true, "The game is running".to_string(), false);
        }
        if busy {
            return ("Working…", false, "Please wait…".to_string(), false);
        }
        if !self.ui.get_game_ready() {
            return (
                "Game not ready",
                false,
                "The Windows game build could not be located".to_string(),
                false,
            );
        }
        if !proton_found {
            return (
                "No Proton found",
                false,
                "A Proton runtime is required to run the Windows game".to_string(),
                false,
            );
        }

        let state = self.mod_state.get();
        let (label, play_ready) = match state {
            ModState::UpToDate => ("Play", true),
            ModState::UpdateAvailable => ("Update & Play", false),
            ModState::Missing => ("Install & Play", false),
            ModState::Checking => {
                if self.ui.get_mod_ready() {
                    ("Play", true)
                } else {
                    ("Install & Play", false)
                }
            }
            ModState::Unknown => {
                if self.ui.get_mod_ready() {
                    ("Play", true)
                } else {
                    ("Install & Play", false)
                }
            }
        };
        let status = match state {
            ModState::UpToDate => "Client files are up to date — ready to join".to_string(),
            ModState::UpdateAvailable => "A client update is required before joining".to_string(),
            ModState::Missing => "Download the TruckersMP client to get started".to_string(),
            ModState::Checking => "Checking the installed client files…".to_string(),
            ModState::Unknown => {
                if self.ui.get_mod_ready() {
                    "Client is installed; remote status is unknown".to_string()
                } else {
                    "Download the TruckersMP client to get started".to_string()
                }
            }
        };
        (label, true, status, play_ready)
    }

    /// Show a message that must survive the `refresh_status` calls triggered by
    /// unrelated state changes (for example "Client update failed").
    pub(super) fn set_status_override(&self, message: impl Into<String>) {
        let message = message.into();
        self.status_override.replace(Some(message.clone()));
        self.ui.set_status_line(message.into());
    }

    pub(super) fn clear_status_override(&self) {
        self.status_override.replace(None);
    }

    pub(super) fn show_mod_state(&self, state: ModState) {
        self.mod_state.set(state);
        self.refresh_mod_state_ui();
    }

    pub(super) fn refresh_mod_state_ui(&self) {
        let state = self.mod_state.get();
        self.ui.set_mod_state(state.label().into());
        self.ui.set_mod_ready(state.installed());
        self.ui.set_mod_up_to_date(state == ModState::UpToDate);
        self.ui.set_mod_checking(state == ModState::Checking);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GameVersionStatus {
    Compatible,
    UpdateRequired { branch: String },
    Outdated,
}

/// Parse the leading dotted numeric components of a game version, ignoring a
/// trailing suffix such as `s`.
fn parse_version_numbers(version: &str) -> Option<Vec<u32>> {
    let mut parts = Vec::new();
    for component in version.trim().split('.') {
        let digits: String = component.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            break;
        }
        parts.push(digits.parse().ok()?);
    }
    (parts.len() >= 2).then_some(parts)
}

fn trim_trailing_zeros(parts: &mut Vec<u32>) {
    while parts.len() > 1 && parts.last() == Some(&0) {
        parts.pop();
    }
}

fn compare_game_version(installed: &str, supported: &str) -> Option<GameVersionStatus> {
    if installed.trim().eq_ignore_ascii_case(supported.trim()) {
        return Some(GameVersionStatus::Compatible);
    }
    let mut installed_parts = parse_version_numbers(installed)?;
    let mut supported_parts = parse_version_numbers(supported)?;
    let branch = format!("temporary_{}_{}", supported_parts[0], supported_parts[1]);
    trim_trailing_zeros(&mut installed_parts);
    trim_trailing_zeros(&mut supported_parts);
    match installed_parts.cmp(&supported_parts) {
        std::cmp::Ordering::Equal => Some(GameVersionStatus::Compatible),
        std::cmp::Ordering::Greater => Some(GameVersionStatus::UpdateRequired { branch }),
        std::cmp::Ordering::Less => Some(GameVersionStatus::Outdated),
    }
}

fn version_notice(game: Game, installed: &str, supported: &str) -> Option<String> {
    let name = game.short_name();
    match compare_game_version(installed, supported)? {
        GameVersionStatus::Compatible => None,
        GameVersionStatus::UpdateRequired { branch } => Some(format!(
            "{name} is version {installed}, but TruckersMP currently supports {supported}. Select the {branch} beta branch in Steam under the game's Properties → Betas until TruckersMP updates."
        )),
        GameVersionStatus::Outdated => Some(format!(
            "{name} is version {installed}, but TruckersMP supports {supported}. Update the game in Steam."
        )),
    }
}

/// Inputs for the copyable diagnostics summary in Settings.
struct DiagnosticsSnapshot<'a> {
    config: &'a Config,
    detection: &'a detect::Detection,
    install: Option<&'a detect::GameInstall>,
    proton: Option<&'a detect::Proton>,
    prefix: &'a Path,
    mod_dir: &'a Path,
    game_mod_dir: &'a Path,
    game_version: Option<&'a str>,
}

/// Tone and one-line status for an installed mod row.
fn mod_row(row: &mods::ModSummary) -> (ModTone, String) {
    let mut parts = Vec::new();
    if row.missing > 0 {
        parts.push(format!("{} missing file(s)", row.missing));
    }
    if row.modified > 0 {
        parts.push(format!("{} modified file(s)", row.modified));
    }
    match row.compatible {
        Some(true) => parts.push("compatible".to_string()),
        Some(false) => parts.push("game version mismatch".to_string()),
        None => {}
    }
    if parts.is_empty() {
        parts.push(if row.source.trim().is_empty() {
            "installed".to_string()
        } else {
            row.source.clone()
        });
    }

    let tone = if row.missing > 0 {
        ModTone::Danger
    } else if row.modified > 0 || row.compatible == Some(false) {
        ModTone::Warning
    } else {
        ModTone::Ok
    };
    (tone, parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::{GameVersionStatus, compare_game_version, version_notice};
    use crate::model::Game;

    #[test]
    fn compares_game_versions_and_builds_branch_names() {
        assert_eq!(
            compare_game_version("1.62.4.2s", "1.62.4.2s"),
            Some(GameVersionStatus::Compatible)
        );
        assert_eq!(
            compare_game_version("1.62.4.0s", "1.62.4s"),
            Some(GameVersionStatus::Compatible)
        );
        assert_eq!(
            compare_game_version("1.62.4.2", "1.62.4.2s"),
            Some(GameVersionStatus::Compatible)
        );
        assert_eq!(
            compare_game_version("1.62.5.0s", "1.62.4.2s"),
            Some(GameVersionStatus::UpdateRequired {
                branch: "temporary_1_62".to_string()
            })
        );
        assert_eq!(
            compare_game_version("1.62.5.0s", "1.62.0.0s"),
            Some(GameVersionStatus::UpdateRequired {
                branch: "temporary_1_62".to_string()
            })
        );
        assert_eq!(
            compare_game_version("1.0.1", "1.0.0"),
            Some(GameVersionStatus::UpdateRequired {
                branch: "temporary_1_0".to_string()
            })
        );
        assert_eq!(
            compare_game_version("1.61.9.0s", "1.62.4.2s"),
            Some(GameVersionStatus::Outdated)
        );
        assert_eq!(compare_game_version("", "1.62.4.2s"), None);
        assert_eq!(compare_game_version("1.62.4.2s", ""), None);
        assert_eq!(compare_game_version("unknown", "1.62.4.2s"), None);
        assert_eq!(compare_game_version("1", "1.62.4.2s"), None);
    }

    #[test]
    fn words_version_mismatch_notices() {
        let newer = version_notice(Game::Ets2, "1.62.5.0s", "1.62.4.2s").unwrap();
        assert!(newer.contains("ETS2 is version 1.62.5.0s"));
        assert!(newer.contains("temporary_1_62"));

        let older = version_notice(Game::Ats, "1.61.9.0s", "1.62.4.2s").unwrap();
        assert!(older.contains("ATS is version 1.61.9.0s"));
        assert!(older.contains("Update the game in Steam."));

        assert_eq!(version_notice(Game::Ets2, "1.62.4.2s", "1.62.4.2s"), None);
        assert_eq!(version_notice(Game::Ets2, "", "1.62.4.2s"), None);
    }
}
