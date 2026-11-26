use slint::{ModelRc, VecModel};
use std::sync::atomic::Ordering;

use crate::detect;
use crate::tmp;
use crate::util;

use super::*;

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

        let install = config
            .game_path(game)
            .map(|path| detect::inspect_game_dir(game, path))
            .or_else(|| detection.game(game).cloned());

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
        let (proton_index, proton) = match proton {
            Some(proton) => (proton_index, Some(proton)),
            None => {
                let index = detection.default_proton_index();
                (index, index.map(|index| detection.protons[index].clone()))
            }
        };

        let prefix = config
            .prefix_path
            .clone()
            .or_else(|| {
                detection
                    .steam_prefix_for(game, install.as_ref().map(|install| install.path.as_path()))
            })
            .unwrap_or_else(|| {
                paths
                    .data_dir
                    .join("prefix")
                    .join(game.app_id().to_string())
            });

        let mod_dir = config.mod_dir(paths);
        let core_present = tmp::local_mod_present(&mod_dir, game);
        if self.mod_game.get() != Some(game) {
            self.mod_game.set(Some(game));
            self.mod_state.set(if core_present {
                ModState::Unknown
            } else {
                ModState::Missing
            });
        } else if !core_present {
            self.mod_state.set(ModState::Missing);
        }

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
        self.ui
            .set_steam_can_start(detection.steam.as_ref().is_some_and(|steam| {
                let root = install
                    .as_ref()
                    .map(|install| steam.root_for_path(&install.path))
                    .unwrap_or_else(|| steam.root.clone());
                detect::Steam::is_flatpak_root(&root)
            }));

        self.refresh_mod_state_ui();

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
        self.ui
            .set_settings_extra_args(config.extra_args.clone().into());
        self.ui.set_rendering_index(config.rendering.index());
        self.ui.set_overlay_enabled(config.enable_overlay);

        if let Some(info) = self.remote.borrow().as_ref() {
            self.ui.set_client_version(info.name.clone().into());
            self.ui
                .set_supported_version(info.supported_version(game).to_string().into());
            self.ui.set_version_known(true);
        } else {
            self.ui.set_version_known(false);
        }

        self.detection.replace(detection);
        self.refresh_status();
    }

    pub(super) fn refresh_status(&self) {
        let busy = self.shared.busy.load(Ordering::SeqCst);
        let running = self.shared.running.load(Ordering::SeqCst);
        let game_ready = self.ui.get_game_ready();
        let proton_index = self.ui.get_proton_index();
        let proton_found = self.ui.get_proton_found();
        let steam_running = self.ui.get_steam_running();
        let state = self.mod_state.get();
        let config = self.config();

        let proton_major = if proton_index >= 0 {
            self.detection
                .borrow()
                .protons
                .get(proton_index as usize)
                .and_then(|proton| proton.major)
                .unwrap_or(0)
        } else {
            0
        };

        let mut notices = Vec::new();
        if self.detection.borrow().steam.is_none() {
            notices.push("Steam was not found. Install Steam and start it once.");
        }
        if !game_ready {
            notices.push(
                "The Windows build of the game is missing. Enable Steam Play/Proton for the game in Steam once.",
            );
        }
        if !proton_found && game_ready {
            notices.push("No Proton runtime was found. Install Proton 9.0 through Steam.");
        }
        if proton_major >= 11 {
            notices.push(
                "Proton 11+ has known Steam IPC problems with TruckersMP; Proton 9 or 8 is recommended.",
            );
        }
        if !steam_running && game_ready && !self.ui.get_steam_can_start() {
            notices.push("Steam is not running. Start Steam and sign in before launching.");
        }
        if config.rendering == crate::model::Rendering::Gl {
            notices.push(
                "OpenGL can fail with the current TruckersMP client; Direct3D 11 is recommended.",
            );
        }
        if state == ModState::UpdateAvailable {
            notices.push("A newer TruckersMP client is available.");
        }
        self.ui.set_notice(notices.join("   ·   ").into());

        let (label, enabled, status, play_ready) = if running {
            ("Stop game", true, "The game is running".to_string(), false)
        } else if busy {
            ("Working…", false, "Please wait…".to_string(), false)
        } else if !self.ui.get_game_ready() {
            (
                "Game not ready",
                false,
                "The Windows game build could not be located".to_string(),
                false,
            )
        } else if !proton_found {
            (
                "No Proton found",
                false,
                "A Proton runtime is required to run the Windows game".to_string(),
                false,
            )
        } else {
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
                ModState::UpdateAvailable => {
                    "A client update is required before joining".to_string()
                }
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
        };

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
