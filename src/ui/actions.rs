use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

use crate::launch;
use crate::runtime;
use crate::tmp::{self, SyncEvent, SyncOutcome};
use crate::util;

use super::workers::{spawn_reader, spawn_waiter};
use super::*;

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
                self.log(format!("Cannot start the game: {error:#}"));
                self.set_status_override("Cannot start the game");
                self.refresh_status();
                return;
            }
        };

        let injector = match launch::prepare_injector(&paths.injector) {
            Ok(path) => path,
            Err(error) => {
                self.log(format!("Could not install the injector: {error:#}"));
                self.set_status_override("Could not install the injector");
                self.refresh_status();
                return;
            }
        };

        let options = Arc::new(resolved.launch_options(&config, mod_dir));
        self.last_options.replace(Some(Arc::clone(&options)));
        let cache_dir = paths.data_dir.join("dlls");
        let flatpak = options.flatpak;
        self.shared.busy.store(true, Ordering::SeqCst);
        self.ui.set_busy(true);
        self.ui.set_primary_enabled(false);
        self.ui.set_status_line("Starting Proton…".into());
        self.ui.set_progress(-1.0);
        self.log("Starting the game through Proton");

        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::Status {
                text: "Preparing the native Direct3D shader compiler…".to_string(),
                fraction: Some(0.0),
            });
            let result = launch::ensure_native_d3dcompiler(&options, &cache_dir)
                .and_then(|_| launch::build_command(&options, &injector))
                .and_then(|mut command| {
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
            let _ = tx.send(Event::Launched(result));
        });
    }

    pub(super) fn finish_launch(&self, result: std::result::Result<Child, String>) {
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
                self.log("Game started. Sign in with your TruckersMP account inside the game.");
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
                self.set_status_override("Could not start the game");
                self.log(format!("Could not start the game: {error}"));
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

    pub(super) fn save_settings(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.log("Cannot change settings while the launcher is busy");
            return;
        }
        self.clear_status_override();
        let old_mod_dir = {
            let config = self.config();
            config.mod_dir(&self.shared.paths)
        };
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        let game_path = self.ui.get_settings_game_path().to_string();
        let prefix = self.ui.get_settings_prefix().to_string();
        let mod_dir = self.ui.get_settings_mod_dir().to_string();
        let extra_args = self.ui.get_settings_extra_args().to_string();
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
            config.extra_args = extra_args;
            config.rendering = rendering;
            config.enable_overlay = overlay;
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

    pub(super) fn detect_paths(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        self.clear_status_override();
        self.with_config_mut(|config| {
            let game = config.game;
            config.set_game_path(game, None);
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
        // Do not inherit the launcher's stdio: xdg-open may be a shell wrapper
        // that keeps a piped stream open long after the browser has started.
        let child = Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                self.log(format!("Could not open {url}: {error}"));
                return;
            }
        };
        // Reap the helper instead of leaving a zombie behind. The wait is
        // quick in practice (xdg-open only hands the URL to the browser), but
        // keep it off the UI thread since a broken desktop can stall it.
        let paths = self.shared.paths.clone();
        let url = url.to_string();
        thread::spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => util::log_line(
                &paths,
                &format!("Opening {url}: xdg-open exited with {status}"),
            ),
            Err(error) => util::log_line(
                &paths,
                &format!("Opening {url}: could not wait for xdg-open: {error}"),
            ),
        });
    }
}
