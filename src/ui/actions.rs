use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

use crate::launch;
use crate::mods;
use crate::runtime;
use crate::tmp::{self, SyncEvent, SyncOutcome};
use crate::util;

use super::workers::{spawn_reader, spawn_waiter};
use super::*;

/// Failure description shared by the setup and worker phases of a launch.
fn launch_failure(singleplayer: bool) -> &'static str {
    if singleplayer {
        "the game in single-player"
    } else {
        "the game"
    }
}

impl AppUi {
    pub(super) fn primary_clicked(&self) {
        if self.shared.running.load(Ordering::SeqCst) {
            self.stop_game();
            return;
        }
        if self.shared.busy.load(Ordering::SeqCst) {
            return;
        }

        let config = self.config();
        let mod_dir = config.mod_dir(&self.shared.paths);
        let state = self.mod_state.get();
        let core_present = tmp::local_mod_present(&mod_dir, config.game);

        if state == ModState::UpToDate && core_present {
            self.launch_game();
        } else {
            self.begin_sync(true);
        }
    }

    pub(super) fn begin_sync(&self, then_play: bool) {
        if self.shared.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.clear_status_override();
        self.pending_play.set(then_play);
        let config = self.config();
        let mod_dir = config.mod_dir(&self.shared.paths);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.ui.set_busy(true);
        self.ui.set_progress(0.02);
        self.ui
            .set_status_line("Preparing the TruckersMP client download…".into());
        self.refresh_status();
        self.log("Downloading or updating the TruckersMP client…");

        let tx = self.tx.clone();
        let shared = self.shared.clone();
        thread::spawn(move || {
            let _guard = lock(&shared.mod_lock);
            let result = tmp::sync(&mod_dir, |event: SyncEvent| {
                let _ = tx.send(Event::Status {
                    text: event.status,
                    fraction: Some(event.fraction),
                });
            });
            let result = result.map_err(|error| format!("{error:#}"));
            let _ = tx.send(Event::SyncFinished(result));
        });
    }

    pub(super) fn finish_sync(&self, result: std::result::Result<SyncOutcome, String>) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.busy.store(false, Ordering::SeqCst);
        self.ui.set_busy(false);
        match result {
            Ok(outcome) => {
                self.clear_status_override();
                self.show_mod_state(ModState::UpToDate);
                self.ui.set_progress(-1.0);
                let mut summary = if outcome.downloaded == 0 {
                    format!(
                        "TruckersMP client is up to date ({} files verified)",
                        outcome.total
                    )
                } else {
                    format!(
                        "TruckersMP client updated: {} file(s), {} downloaded",
                        outcome.total,
                        util::human_bytes(outcome.bytes)
                    )
                };
                if outcome.archived > 0 {
                    summary.push_str(&format!("; {} obsolete file(s) archived", outcome.archived));
                }
                self.log(summary);
                if self.pending_play.replace(false) {
                    self.launch_game();
                } else {
                    self.refresh_status();
                }
            }
            Err(error) => {
                let pending_play = self.pending_play.replace(false);
                let config = self.config();
                let mod_dir = config.mod_dir(&self.shared.paths);
                let core_present = tmp::local_mod_present(&mod_dir, config.game);
                if pending_play && core_present {
                    self.log(format!(
                        "Client update failed ({error}); starting the installed client anyway"
                    ));
                    if self.mod_state.get() == ModState::Checking {
                        self.show_mod_state(ModState::Unknown);
                    }
                    self.ui.set_progress(-1.0);
                    self.launch_game();
                } else {
                    self.ui.set_progress(-1.0);
                    self.log(format!("Client update failed: {error}"));
                    if self.mod_state.get() == ModState::Checking {
                        self.show_mod_state(ModState::Unknown);
                    }
                    self.set_status_override("Client update failed");
                    self.refresh_status();
                }
            }
        }
    }

    pub(super) fn launch_game(&self) {
        self.start_launch(false);
    }

    pub(super) fn launch_singleplayer(&self) {
        self.start_launch(true);
    }

    fn start_launch(&self, singleplayer: bool) {
        if self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        if self.shared.busy.load(Ordering::SeqCst) {
            return;
        }
        self.clear_status_override();
        let config = self.config();
        let paths = &self.shared.paths;
        let mod_dir = config.mod_dir(paths);

        let resolved = match runtime::resolve(&config, paths) {
            Ok(resolved) => resolved,
            Err(error) => {
                let failure = launch_failure(singleplayer);
                self.log(format!("Cannot start {failure}: {error:#}"));
                self.set_status_override(format!("Cannot start {failure}"));
                self.refresh_status();
                return;
            }
        };

        let injector = if singleplayer {
            None
        } else {
            match launch::prepare_injector(&paths.injector) {
                Ok(path) => Some(path),
                Err(error) => {
                    self.log(format!("Could not install the injector: {error:#}"));
                    self.set_status_override("Could not install the injector");
                    self.refresh_status();
                    return;
                }
            }
        };

        let options = Arc::new(resolved.launch_options(&config, mod_dir));
        self.last_options.replace(Some(Arc::clone(&options)));
        let cache_dir = paths.data_dir.join("dlls");
        let helper_path = launch::flatpak_helper_path(&paths.injector);
        let flatpak = options.flatpak;
        self.shared.busy.store(true, Ordering::SeqCst);
        self.ui.set_busy(true);
        self.ui.set_primary_enabled(false);
        self.ui.set_status_line("Starting Proton…".into());
        self.ui.set_progress(-1.0);
        self.log(if singleplayer {
            "Starting the game in single-player through Proton"
        } else {
            "Starting the game through Proton"
        });

        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::Status {
                text: "Preparing the native Direct3D shader compiler…".to_string(),
                fraction: Some(0.0),
            });
            let result = launch::ensure_native_d3dcompiler(&options, &cache_dir)
                .and_then(|_| match &injector {
                    Some(injector) => launch::build_command(&options, injector),
                    None => launch::build_singleplayer_command(&options, &helper_path),
                })
                .and_then(|mut command| {
                    if let Some(app) = &options.companion_app {
                        let _ = tx.send(Event::Log(format!(
                            "Starting companion app: {}",
                            app.display()
                        )));
                    }
                    launch::start_companion(&options, |wait| {
                        let _ = tx.send(Event::Status {
                            text: format!("Waiting {wait}s for the companion app…"),
                            fraction: None,
                        });
                    })?;
                    if flatpak {
                        launch::stop_flatpak_steam();
                    }
                    command
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    launch::spawn(&mut command)
                })
                .map_err(|error| format!("{error:#}"));
            if let Ok(child) = &result {
                let _ = tx.send(Event::Log(format!("Proton started (pid {})", child.id())));
            }
            let _ = tx.send(Event::Launched {
                result,
                singleplayer,
            });
        });
    }

    pub(super) fn finish_launch(
        &self,
        result: std::result::Result<Child, String>,
        singleplayer: bool,
    ) {
        match result {
            Ok(mut child) => {
                self.clear_status_override();
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                *lock(&self.shared.child) = Some(child);
                self.shared.running.store(true, Ordering::SeqCst);
                self.shared.busy.store(false, Ordering::SeqCst);
                self.ui.set_busy(false);
                self.ui.set_running(true);
                self.ui.set_progress(-1.0);
                self.log(if singleplayer {
                    "Single-player game started."
                } else {
                    "Game started. Sign in with your TruckersMP account inside the game."
                });
                if let Some(stdout) = stdout {
                    spawn_reader(self.tx.clone(), stdout);
                }
                if let Some(stderr) = stderr {
                    spawn_reader(self.tx.clone(), stderr);
                }
                spawn_waiter(self.shared.clone(), self.tx.clone());
                self.refresh_status();
            }
            Err(error) => {
                self.shared.busy.store(false, Ordering::SeqCst);
                self.ui.set_busy(false);
                self.ui.set_progress(-1.0);
                let failure = launch_failure(singleplayer);
                self.set_status_override(format!("Could not start {failure}"));
                self.log(format!("Could not start {failure}: {error}"));
                self.refresh_status();
            }
        }
    }

    pub(super) fn stop_game(&self) {
        // Keep the launcher busy until the detached `kill_wine` call has
        // finished; otherwise a second click can start a new Proton process
        // while the old wineserver is still being killed.
        if self.shared.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.shared.busy.swap(true, Ordering::SeqCst) {
            self.shared.stopping.store(false, Ordering::SeqCst);
            return;
        }
        self.clear_status_override();
        self.log("Stopping the game…");
        self.shared.running.store(false, Ordering::SeqCst);
        self.ui.set_running(false);
        self.ui.set_busy(true);
        self.ui.set_status_line("Stopping the game…".into());
        self.ui.set_progress(-1.0);
        self.refresh_status();

        {
            let mut child = lock(&self.shared.child);
            if let Some(mut child) = child.take() {
                let _ = child.kill();
            }
        }

        let options = self.last_options.borrow().clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            if let Some(options) = options {
                // The child kill above is the best-effort fallback.
                let _ = launch::kill_wine(&options);
            }
            let _ = tx.send(Event::Stopped);
        });
    }

    pub(super) fn finish_stop(&self) {
        self.shared.stopping.store(false, Ordering::SeqCst);
        self.shared.busy.store(false, Ordering::SeqCst);
        self.ui.set_busy(false);
        self.ui.set_progress(-1.0);
        self.log("Game stopped");
        self.refresh_status();
    }

    pub(super) fn select_game(&self, kind: GameKind) {
        let Some(game) = game_from_kind(kind) else {
            return;
        };
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.log("Finish the current operation before switching games");
            return;
        }
        let changed = self.with_config_mut(|config| {
            if config.game == game {
                false
            } else {
                config.game = game;
                true
            }
        });
        if !changed {
            return;
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.save_config();
        self.reset_mod_identity();
        self.ui.set_page(AppPage::Home);
        self.refresh_local();
        self.start_mod_check();
        self.log(format!("Switched to {}", game.display_name()));
    }

    pub(super) fn select_proton(&self, index: i32) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        if index < 0 {
            return;
        }
        let proton = {
            let detection = self.detection.borrow();
            detection.protons.get(index as usize).cloned()
        };
        let Some(proton) = proton else {
            return;
        };
        self.with_config_mut(|config| config.proton_path = Some(proton.directory.clone()));
        self.save_config();
        self.refresh_local();
        self.log(format!("Selected Proton: {}", proton.name));
    }

    pub(super) fn select_rendering(&self, index: i32) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        let rendering = crate::model::Rendering::from_index(index);
        self.with_config_mut(|config| config.rendering = rendering);
        self.save_config();
        self.refresh_local();
        self.log(format!("Rendering backend: {}", rendering.label()));
    }

    pub(super) fn set_overlay(&self, enabled: bool) {
        self.with_config_mut(|config| config.enable_overlay = enabled);
        self.ui.set_overlay_enabled(enabled);
        self.save_config();
    }

    pub(super) fn set_gamemode(&self, enabled: bool) {
        self.with_config_mut(|config| config.gamemode = enabled);
        self.ui.set_gamemode_enabled(enabled);
        self.save_config();
    }

    pub(super) fn set_mangohud(&self, enabled: bool) {
        self.with_config_mut(|config| config.mangohud = enabled);
        self.ui.set_mangohud_enabled(enabled);
        self.save_config();
    }

    pub(super) fn save_settings(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.log("Cannot change settings while the launcher is busy");
            return;
        }
        self.clear_status_override();
        let (old_mod_dir, old_companion_wait) = {
            let config = self.config();
            (config.mod_dir(&self.shared.paths), config.companion_wait)
        };
        let companion_wait_input = self.ui.get_settings_companion_wait().to_string();
        let companion_wait = match crate::config::parse_companion_wait(&companion_wait_input) {
            Some(seconds) => seconds,
            None => {
                self.log(format!(
                    "Invalid companion start delay `{}`; keeping {old_companion_wait} seconds",
                    companion_wait_input.trim()
                ));
                old_companion_wait
            }
        };
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        let game_path = self.ui.get_settings_game_path().to_string();
        let prefix = self.ui.get_settings_prefix().to_string();
        let mod_dir = self.ui.get_settings_mod_dir().to_string();
        let game_mod_dir = self.ui.get_settings_game_mod_dir().to_string();
        let extra_args = self.ui.get_settings_extra_args().to_string();
        let companion_app = self.ui.get_settings_companion_app().to_string();
        let rendering = crate::model::Rendering::from_index(self.ui.get_rendering_index());
        let overlay = self.ui.get_overlay_enabled();

        let auto_game_path = self.settings_game_path_auto.borrow().clone();
        let game_path_override = if game_path.trim().is_empty() {
            None
        } else if auto_game_path.as_deref() == Some(game_path.trim()) {
            // The field still shows the automatically detected path, so keep
            // using detection instead of pinning it as a permanent override.
            None
        } else {
            Some(PathBuf::from(game_path.trim()))
        };

        self.with_config_mut(|config| {
            let current_game = config.game;
            config.set_game_path(current_game, game_path_override);
            config.prefix_path = if prefix.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(prefix.trim()))
            };
            config.mod_dir = if mod_dir.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(mod_dir.trim()))
            };
            config.set_game_mods_dir(
                current_game,
                if game_mod_dir.trim().is_empty() {
                    None
                } else {
                    Some(PathBuf::from(game_mod_dir.trim()))
                },
            );
            config.extra_args = extra_args;
            config.rendering = rendering;
            config.enable_overlay = overlay;
            config.companion_app = if companion_app.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(companion_app.trim()))
            };
            config.companion_wait = companion_wait;
        });
        let new_mod_dir = {
            let config = self.config();
            config.mod_dir(&self.shared.paths)
        };
        if new_mod_dir != old_mod_dir {
            // The mod state belongs to the old directory.
            self.reset_mod_identity();
        }
        self.save_config();
        self.refresh_local();
        self.log("Settings saved");
        self.start_mod_check();
    }

    pub(super) fn browse_companion(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.log("Finish the current operation before choosing a companion app");
            return;
        }

        let current = self.ui.get_settings_companion_app().to_string();
        let start_directory = Path::new(current.trim())
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty() && directory.is_dir())
            .map(Path::to_path_buf)
            .or_else(dirs::home_dir);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("Select a companion app");
            if let Some(directory) = start_directory {
                dialog = dialog.set_directory(directory);
            }
            let _ = tx.send(Event::CompanionFilePicked(dialog.pick_file()));
        });
    }

    fn open_troubleshooting_path(
        &self,
        label: &str,
        candidates: impl IntoIterator<Item = PathBuf>,
    ) {
        let mut first = None;
        for path in candidates {
            if path.exists() {
                self.log(format!("Opening {label}: {}", path.display()));
                self.open_target(path.into_os_string(), label.to_string());
                return;
            }
            if first.is_none() {
                first = Some(path);
            }
        }
        if let Some(path) = first {
            self.log(format!("No {label} found yet: {}", path.display()));
        }
    }

    fn with_document_fallbacks(documents: &Path, mut candidates: Vec<PathBuf>) -> Vec<PathBuf> {
        candidates.push(documents.to_path_buf());
        if let Some(parent) = documents.parent() {
            candidates.push(parent.to_path_buf());
        }
        candidates
    }

    pub(super) fn open_game_log(&self) {
        let prefix = self.current_prefix();
        let game = self.config().game;
        let documents = mods::dirs::game_documents_dir(&prefix, game);
        let candidates =
            Self::with_document_fallbacks(&documents, vec![documents.join("game.log.txt")]);
        self.open_troubleshooting_path("game log", candidates);
    }

    pub(super) fn open_truckersmp_logs(&self) {
        let prefix = self.current_prefix();
        let game = self.config().game;
        let documents = mods::dirs::game_documents_dir(&prefix, game);
        let base = documents.with_file_name(format!("{}MP", game.short_name()));
        let candidates = Self::with_document_fallbacks(
            &documents,
            vec![base.join("logs"), base.join("Logs"), base],
        );
        self.open_troubleshooting_path("TruckersMP logs", candidates);
    }

    pub(super) fn open_profiles(&self) {
        let prefix = self.current_prefix();
        let game = self.config().game;
        let documents = mods::dirs::game_documents_dir(&prefix, game);
        let candidates =
            Self::with_document_fallbacks(&documents, vec![documents.join("profiles")]);
        self.open_troubleshooting_path("profiles folder", candidates);
    }

    pub(super) fn open_launcher_log(&self) {
        let log = &self.shared.paths.log_file;
        let mut candidates = vec![log.clone()];
        if let Some(parent) = log.parent() {
            candidates.push(parent.to_path_buf());
        }
        candidates.push(self.shared.paths.data_dir.clone());
        self.open_troubleshooting_path("launcher log", candidates);
    }

    pub(super) fn open_injector_log(&self) {
        let prefix = self.current_prefix();
        let user_dir = mods::dirs::prefix_user_dir(&prefix);
        let temp = user_dir.join("Temp");
        let candidates = vec![temp.join("haulnix-injector.log"), temp, user_dir];
        self.open_troubleshooting_path("injector log", candidates);
    }

    pub(super) fn detect_paths(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        self.clear_status_override();
        self.with_config_mut(|config| {
            let game = config.game;
            config.set_game_path(game, None);
            config.set_game_mods_dir(game, None);
            config.prefix_path = None;
            config.proton_path = None;
        });
        self.save_config();
        self.refresh_local();
        self.log("Reset paths to automatic detection");
    }

    pub(super) fn reset_paths(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        self.clear_status_override();
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.with_config_mut(|config| {
            config.ets2_path = None;
            config.ats_path = None;
            config.prefix_path = None;
            config.mod_dir = None;
            config.ets2_mod_dir = None;
            config.ats_mod_dir = None;
            config.proton_path = None;
        });
        // The previous mod state described a different directory and game path.
        self.reset_mod_identity();
        self.show_mod_state(ModState::Unknown);
        self.save_config();
        self.refresh_local();
        // Start a fresh check instead of waiting for a stale one that exits on
        // the generation mismatch and would leave the UI on "Checking…".
        self.start_mod_check();
        self.log("Reset all path overrides");
    }

    pub(super) fn open_url(&self, url: &str) {
        if !url.starts_with("https://") {
            return;
        }
        self.open_target(std::ffi::OsString::from(url), url.to_string());
    }

    /// Open a URL through the desktop portal, or hand it to `xdg-open` (on the
    /// host inside Flatpak) without inheriting the launcher's stdio and without
    /// blocking the UI while the helper runs.
    fn open_target(&self, target: std::ffi::OsString, label: String) {
        let paths = self.shared.paths.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let report = |message: String| {
                util::log_line(&paths, &message);
                let _ = tx.send(Event::Log(message));
            };
            let text = target.to_string_lossy();
            if text.starts_with("https://") && crate::portal::open_uri(&text).is_ok() {
                return;
            }
            let mut probe = Command::new("xdg-open");
            probe.arg(&target);
            let mut command = crate::host::wrap(probe);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = command.spawn();
            let mut child = match child {
                Ok(child) => child,
                Err(error) => {
                    report(format!("Opening {label}: {error}"));
                    return;
                }
            };
            match child.wait() {
                Ok(status) if status.success() => {}
                Ok(status) => report(format!("Opening {label}: xdg-open exited with {status}")),
                Err(error) => report(format!(
                    "Opening {label}: could not wait for xdg-open: {error}"
                )),
            }
        });
    }

    pub(super) fn install_mod_from_field(&self) {
        let path = self.ui.get_mod_install_path().to_string();
        let path = path.trim();
        if path.is_empty() {
            self.set_mod_notice("Choose a mod package first");
            return;
        }
        self.install_mod(PathBuf::from(path));
    }

    fn begin_mod_operation(
        &self,
        action: String,
        status: &str,
        progress: f32,
    ) -> Option<mods::Location> {
        if self.shared.running.load(Ordering::SeqCst) {
            self.set_mod_notice("Stop the game before changing mods");
            return None;
        }
        if self.shared.busy.swap(true, Ordering::SeqCst) {
            self.set_mod_notice("Another operation is already running");
            return None;
        }

        let location = self.mods_location();
        if !location.available() {
            self.shared.busy.store(false, Ordering::SeqCst);
            self.set_mod_notice(super::state::PREFIX_MISSING_NOTICE);
            return None;
        }

        self.clear_status_override();
        self.ui.set_busy(true);
        self.ui.set_progress(progress);
        self.ui.set_mod_status(status.into());
        self.ui.set_mod_notice("".into());
        self.log(action);
        Some(location)
    }

    fn end_mod_operation(&self) {
        self.shared.busy.store(false, Ordering::SeqCst);
        self.ui.set_busy(false);
        self.ui.set_progress(-1.0);
    }

    pub(super) fn install_mod(&self, path: PathBuf) {
        let Some(location) = self.begin_mod_operation(
            format!("Installing the game mod {}", path.display()),
            "Inspecting the mod package…",
            0.02,
        ) else {
            return;
        };

        self.ui.set_page(AppPage::Mods);
        let mod_dir = location.mod_dir;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = mods::install(&path, &mod_dir, |event| {
                let _ = tx.send(Event::ModProgress {
                    text: event.status,
                    fraction: event.fraction,
                });
            })
            .map_err(|error| format!("{error:#}"));
            let _ = tx.send(Event::ModInstalled(result));
        });
    }

    pub(super) fn finish_mod_install(
        &self,
        result: std::result::Result<mods::InstallOutcome, String>,
    ) {
        self.end_mod_operation();
        match result {
            Ok(outcome) => {
                let mut summary = format!("Installed {}", outcome.package.title);
                if outcome.replaced {
                    summary.push_str(" (updated)");
                }
                if outcome.archived > 0 {
                    summary.push_str(&format!(
                        "; {} old file(s) moved to the obsolete folder",
                        outcome.archived
                    ));
                }
                self.log(&summary);
                self.ui.set_mod_status("Mod installed".into());
                self.ui.set_mod_notice(summary.into());
                self.ui.set_mod_install_path("".into());
                self.refresh_local();
                self.refresh_status();
            }
            Err(error) => {
                self.log(format!("Could not install the game mod: {error}"));
                self.ui.set_mod_status("Install failed".into());
                self.ui.set_mod_notice(error.into());
                self.refresh_status();
            }
        }
    }

    pub(super) fn uninstall_mod(&self, id: &str) {
        let Some(location) = self.begin_mod_operation(
            format!("Removing the game mod {id}"),
            "Removing the mod…",
            0.0,
        ) else {
            return;
        };

        let id = id.to_string();
        let mod_dir = location.mod_dir;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result =
                mods::uninstall(&mod_dir, &id, false).map_err(|error| format!("{error:#}"));
            let _ = tx.send(Event::ModUninstalled(result));
        });
    }

    pub(super) fn finish_mod_uninstall(
        &self,
        result: std::result::Result<mods::UninstallOutcome, String>,
    ) {
        self.end_mod_operation();
        match result {
            Ok(outcome) => {
                let summary = format!(
                    "Removed {} mod file(s){}",
                    outcome.removed,
                    if outcome.missing > 0 {
                        format!("; {} already missing", outcome.missing)
                    } else {
                        String::new()
                    }
                );
                self.log(&summary);
                self.ui.set_mod_status("Mod removed".into());
                self.ui.set_mod_notice(summary.into());
                self.refresh_local();
                self.refresh_status();
            }
            Err(error) => {
                self.log(format!("Could not remove the game mod: {error}"));
                self.ui.set_mod_status("Removal failed".into());
                self.ui.set_mod_notice(error.into());
                self.refresh_status();
            }
        }
    }

    pub(super) fn browse_mod(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.set_mod_notice("Finish the current operation before choosing a mod");
            return;
        }

        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Select a mod package")
                .add_filter("Mod packages", &["scs", "zip", "7z", "001"]);
            if let Some(home) = dirs::home_dir() {
                dialog = dialog.set_directory(home);
            }
            let _ = tx.send(Event::ModFilePicked(dialog.pick_file()));
        });
    }

    pub(super) fn reveal_mods(&self) {
        let dir = self.mods_location().mod_dir;
        if !dir.is_dir() {
            self.set_mod_notice("The mod folder does not exist yet; install a mod first");
            return;
        }
        let label = dir.display().to_string();
        self.open_target(dir.into_os_string(), label);
    }

    pub(super) fn refresh_mods(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.set_mod_notice("Finish the current operation before refreshing mods");
            return;
        }
        self.refresh_local();
        self.ui.set_mod_status("Mod list refreshed".into());
        self.log("Refreshed the installed game mods");
    }

    fn set_mod_notice(&self, message: impl Into<String>) {
        self.ui.set_mod_notice(message.into().into());
    }
}
