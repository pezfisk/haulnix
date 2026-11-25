use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::config::{AppPaths, Config};
use crate::detect::{self, Detection};
use crate::launch::{self, LaunchOptions};
use crate::model::Game;
use crate::runtime;
use crate::tmp::{self, Server, SyncEvent, SyncOutcome};
use crate::util;

slint::include_modules!();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModState {
    Unknown,
    Checking,
    Missing,
    UpdateAvailable,
    UpToDate,
}

impl ModState {
    fn label(self) -> &'static str {
        match self {
            ModState::Unknown => "Unknown",
            ModState::Checking => "Checking…",
            ModState::Missing => "Not installed",
            ModState::UpdateAvailable => "Update required",
            ModState::UpToDate => "Up to date",
        }
    }

    fn installed(self) -> bool {
        !matches!(self, ModState::Missing)
    }
}

struct Shared {
    paths: AppPaths,
    config: Mutex<Config>,
    busy: AtomicBool,
    running: AtomicBool,
    child: Mutex<Option<Child>>,
    mod_lock: Mutex<()>,
    generation: AtomicU64,
}

/// A panic in a worker must not wedge the UI on a poisoned lock. None of these
/// mutexes guard invariants that a panic could leave half-updated.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

enum Event {
    Log(String),
    Status { text: String, fraction: Option<f32> },
    Running(bool),
    ModState(ModState),
    Servers(Vec<Server>),
    ClientInfo(std::result::Result<tmp::ClientInfo, String>),
    SyncFinished(std::result::Result<SyncOutcome, String>),
    Launched(std::result::Result<Child, String>),
}

struct AppUi {
    ui: AppWindow,
    shared: Arc<Shared>,
    detection: RefCell<Detection>,
    remote: RefCell<Option<tmp::ClientInfo>>,
    mod_state: Cell<ModState>,
    mod_game: Cell<Option<Game>>,
    pending_play: Cell<bool>,
    last_options: RefCell<Option<LaunchOptions>>,
    last_steam_check: Cell<Instant>,
    tx: Sender<Event>,
    rx: RefCell<Receiver<Event>>,
    timer: RefCell<Option<Timer>>,
    #[cfg(debug_assertions)]
    autoplay_at: Cell<Option<Instant>>,
}

pub fn run(game: Option<Game>) -> Result<()> {
    let paths = AppPaths::new()?;
    let mut config = Config::load(&paths.config_file);
    if let Some(game) = game
        && config.game != game
    {
        config.game = game;
        if let Err(error) = config.save(&paths.config_file) {
            eprintln!("warning: could not save the configuration: {error:#}");
        }
    }
    let ui = match AppWindow::new() {
        Ok(ui) => ui,
        Err(error) => {
            let message = error.to_string();
            // The winit backend picks the OpenGL renderer by default and does
            // not retry when the driver or EGL setup cannot create a context.
            // The software renderer is compiled in, so restart with it instead
            // of failing to start the launcher.
            if std::env::var_os("SLINT_BACKEND").is_none()
                && (message.contains("OpenGL") || message.contains("glutin"))
            {
                return restart_with_software(&paths, &message);
            }
            return Err(anyhow!("could not create the window: {error}"));
        }
    };

    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Shared {
        paths: paths.clone(),
        config: Mutex::new(config),
        busy: AtomicBool::new(false),
        running: AtomicBool::new(false),
        child: Mutex::new(None),
        mod_lock: Mutex::new(()),
        generation: AtomicU64::new(0),
    });

    let app = Rc::new(AppUi {
        ui,
        shared,
        detection: RefCell::new(Detection::default()),
        remote: RefCell::new(None),
        mod_state: Cell::new(ModState::Unknown),
        mod_game: Cell::new(None),
        pending_play: Cell::new(false),
        last_options: RefCell::new(None),
        last_steam_check: Cell::new(Instant::now()),
        tx,
        rx: RefCell::new(rx),
        timer: RefCell::new(None),
        #[cfg(debug_assertions)]
        autoplay_at: Cell::new(None),
    });

    app.ui
        .set_app_version(format!("v{} · unofficial", env!("CARGO_PKG_VERSION")).into());
    app.ui
        .set_data_dir(paths.data_dir.to_string_lossy().to_string().into());
    app.ui
        .set_log_path(paths.log_file.to_string_lossy().to_string().into());
    app.log(format!(
        "TruckersMP Linux {} starting",
        env!("CARGO_PKG_VERSION")
    ));
    app.log(format!("Data directory: {}", paths.data_dir.display()));

    app.refresh_local();
    app.wire_callbacks();
    app.start_timer();
    app.start_background_checks();

    if let Ok(page) = std::env::var("TRUCKERSMP_LINUX_PAGE")
        && let Ok(page) = page.parse::<i32>()
    {
        app.ui.set_page(page.clamp(0, 3));
    }
    if let Ok(filter) = std::env::var("TRUCKERSMP_LINUX_FILTER")
        && let Ok(filter) = filter.parse::<i32>()
    {
        app.ui.set_server_filter(filter.clamp(0, 2));
    }

    #[cfg(debug_assertions)]
    if std::env::var_os("TRUCKERSMP_LINUX_AUTOPLAY").is_some() {
        app.autoplay_at
            .set(Some(Instant::now() + Duration::from_secs(3)));
    }

    if let Err(error) = app.ui.run() {
        let message = error.to_string();
        if std::env::var_os("SLINT_BACKEND").is_none()
            && (message.contains("OpenGL") || message.contains("glutin"))
        {
            return restart_with_software(&paths, &message);
        }
        return Err(anyhow!("the UI stopped with an error: {error}"));
    }
    Ok(())
}

/// Re-run the launcher in a fresh process with Slint's software renderer.
/// This is used when the default OpenGL renderer cannot create a context.
fn restart_with_software(paths: &AppPaths, message: &str) -> Result<()> {
    util::log_line(
        paths,
        &format!("OpenGL renderer unavailable ({message}); retrying with the software renderer"),
    );
    let executable = std::env::current_exe().context("could not locate the launcher executable")?;
    let error = std::process::Command::new(executable)
        .args(std::env::args_os().skip(1))
        .env("SLINT_BACKEND", "winit-software")
        .exec();
    Err(anyhow!(
        "could not restart the launcher with the software renderer: {error}"
    ))
}

impl AppUi {
    fn config(&self) -> Config {
        lock(&self.shared.config).clone()
    }

    fn save_config(&self) {
        let config = self.config();
        if let Err(error) = config.save(&self.shared.paths.config_file) {
            self.log(format!("Could not save settings: {error:#}"));
        }
    }

    fn log(&self, message: impl AsRef<str>) {
        util::log_line(&self.shared.paths, message.as_ref());
        self.append_activity(message.as_ref());
    }

    fn append_activity(&self, message: &str) {
        let mut text = self.ui.get_activity().to_string();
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
        self.ui.set_activity(text.into());
    }

    fn wire_callbacks(self: &Rc<Self>) {
        // The window owns the callback closures, so capturing a strong Rc here
        // would create a reference cycle. Weak handles keep the AppUi (and the
        // window it owns) freeable; `run` holds the strong reference meanwhile.
        let weak = Rc::downgrade(self);

        let app = weak.clone();
        self.ui.on_primary_clicked(move || {
            if let Some(app) = app.upgrade() {
                app.primary_clicked();
            }
        });
        let app = weak.clone();
        self.ui.on_check_clicked(move || {
            if let Some(app) = app.upgrade() {
                app.begin_sync(false);
            }
        });
        let app = weak.clone();
        self.ui.on_refresh_clicked(move || {
            if let Some(app) = app.upgrade() {
                app.refresh_local();
                app.start_background_checks();
                app.log("Refreshed local installation details");
            }
        });
        let app = weak.clone();
        self.ui.on_servers_refresh(move || {
            if let Some(app) = app.upgrade() {
                app.start_server_fetch();
            }
        });
        let app = weak.clone();
        self.ui.on_page_selected(move |page| {
            if let Some(app) = app.upgrade() {
                app.ui.set_page(page);
            }
        });
        let app = weak.clone();
        self.ui.on_game_selected(move |value| {
            if let Some(app) = app.upgrade() {
                app.select_game(value.as_str());
            }
        });
        let app = weak.clone();
        self.ui.on_filter_selected(move |filter| {
            if let Some(app) = app.upgrade() {
                app.ui.set_server_filter(filter);
            }
        });
        let app = weak.clone();
        self.ui.on_proton_selected(move |index| {
            if let Some(app) = app.upgrade() {
                app.select_proton(index);
            }
        });
        let app = weak.clone();
        self.ui.on_rendering_selected(move |index| {
            if let Some(app) = app.upgrade() {
                app.select_rendering(index);
            }
        });
        let app = weak.clone();
        self.ui.on_overlay_toggled(move |enabled| {
            if let Some(app) = app.upgrade() {
                app.set_overlay(enabled);
            }
        });
        let app = weak.clone();
        self.ui.on_save_settings(move || {
            if let Some(app) = app.upgrade() {
                app.save_settings();
            }
        });
        let app = weak.clone();
        self.ui.on_detect_paths(move || {
            if let Some(app) = app.upgrade() {
                app.detect_paths();
            }
        });
        let app = weak.clone();
        self.ui.on_reset_paths(move || {
            if let Some(app) = app.upgrade() {
                app.reset_paths();
            }
        });
        let app = weak.clone();
        self.ui.on_clear_log(move || {
            if let Some(app) = app.upgrade() {
                app.ui.set_activity("".into());
            }
        });
        let app = weak;
        self.ui.on_open_url(move |url| {
            if let Some(app) = app.upgrade() {
                app.open_url(url.as_str());
            }
        });
    }

    fn start_timer(self: &Rc<Self>) {
        let timer = Timer::default();
        let app = Rc::downgrade(self);
        timer.start(TimerMode::Repeated, Duration::from_millis(80), move || {
            if let Some(app) = app.upgrade() {
                app.tick();
            }
        });
        *self.timer.borrow_mut() = Some(timer);
    }

    fn tick(&self) {
        let events: Vec<Event> = self.rx.borrow_mut().try_iter().collect();
        for event in events {
            self.handle_event(event);
        }

        #[cfg(debug_assertions)]
        if let Some(at) = self.autoplay_at.get()
            && Instant::now() >= at
        {
            self.autoplay_at.set(None);
            self.primary_clicked();
        }

        if self.last_steam_check.get().elapsed() >= Duration::from_secs(3) {
            self.last_steam_check.set(Instant::now());
            let running = detect::steam_running();
            if running != self.ui.get_steam_running() {
                self.ui.set_steam_running(running);
                self.refresh_status();
            }
        }
    }

    fn handle_event(&self, event: Event) {
        match event {
            Event::Log(line) => self.log(line),
            Event::Status { text, fraction } => {
                self.ui.set_status_line(text.into());
                match fraction {
                    Some(fraction) => self.ui.set_progress(fraction),
                    None => self.ui.set_progress(-1.0),
                }
            }
            Event::Running(running) => {
                self.shared.running.store(running, Ordering::SeqCst);
                self.ui.set_running(running);
                if !running {
                    self.shared.busy.store(false, Ordering::SeqCst);
                    self.ui.set_busy(false);
                    self.ui.set_progress(-1.0);
                }
                self.refresh_status();
            }
            Event::ModState(state) => {
                self.mod_state.set(state);
                self.ui.set_mod_state(state.label().into());
                self.ui.set_mod_ready(state.installed());
                self.refresh_status();
            }
            Event::Servers(servers) => self.apply_servers(servers),
            Event::ClientInfo(Ok(info)) => self.apply_client_info(info),
            Event::ClientInfo(Err(error)) => {
                self.log(format!("Could not query the TruckersMP API: {error}"));
                self.refresh_status();
            }
            Event::SyncFinished(result) => self.finish_sync(result),
            Event::Launched(result) => self.finish_launch(result),
        }
    }

    fn apply_client_info(&self, info: tmp::ClientInfo) {
        let game = self.config().game;
        self.ui.set_client_version(info.name.clone().into());
        self.ui
            .set_supported_version(info.supported_version(game).to_string().into());
        self.log(format!(
            "TruckersMP client {} supports {} {}",
            info.name,
            game.short_name(),
            info.supported_version(game)
        ));
        self.remote.replace(Some(info));
        self.refresh_status();
    }

    fn apply_servers(&self, servers: Vec<Server>) {
        let current_game = self.config().game.api_key().to_ascii_uppercase();
        let mut servers = servers;
        servers.sort_by(|a, b| {
            let a_current = a.game.eq_ignore_ascii_case(&current_game);
            let b_current = b.game.eq_ignore_ascii_case(&current_game);
            b_current
                .cmp(&a_current)
                .then_with(|| {
                    a.game
                        .to_ascii_uppercase()
                        .cmp(&b.game.to_ascii_uppercase())
                })
                .then_with(|| b.online.cmp(&a.online))
                .then_with(|| b.players.cmp(&a.players))
        });

        let online_count = servers.iter().filter(|server| server.online).count() as i32;
        let ets2_players: i64 = servers
            .iter()
            .filter(|server| server.online && server.game.eq_ignore_ascii_case("ets2"))
            .map(|server| server.players)
            .sum();
        let ats_players: i64 = servers
            .iter()
            .filter(|server| server.online && server.game.eq_ignore_ascii_case("ats"))
            .map(|server| server.players)
            .sum();

        let rows: Vec<ServerInfo> = servers
            .iter()
            .map(|server| {
                let location = if server.shortname.is_empty() {
                    server.name.as_str()
                } else {
                    server.shortname.as_str()
                };
                let mut facts = Vec::new();
                if server.speedlimiter > 0 {
                    facts.push(format!("{} km/h limit", server.speedlimiter));
                } else {
                    facts.push("no speed limit".to_string());
                }
                if server.collisions {
                    facts.push("collisions".to_string());
                }
                if server.promods {
                    facts.push("ProMods".to_string());
                }
                if server.event {
                    facts.push("event".to_string());
                }

                ServerInfo {
                    name: SharedString::from(format!("{} · {}", location, server.name)),
                    game: SharedString::from(server.game.to_ascii_uppercase()),
                    players_label: SharedString::from(format!(
                        "{} / {}",
                        server.players, server.maxplayers
                    )),
                    queue_label: SharedString::from(if server.queue > 0 {
                        format!("+{}", server.queue)
                    } else {
                        String::new()
                    }),
                    queue: server.queue as i32,
                    players: server.players as i32,
                    maxplayers: server.maxplayers.max(1) as i32,
                    online: server.online,
                    detail: SharedString::from(facts.join(" · ")),
                }
            })
            .collect();

        self.ui
            .set_servers(ModelRc::from(Rc::new(VecModel::from(rows))));
        self.ui.set_online_servers(online_count);
        self.ui.set_online_ets2(ets2_players as i32);
        self.ui.set_online_ats(ats_players as i32);
        if online_count > 0 {
            self.log(format!(
                "Server list updated: {} servers online, {} players in ETS2 and {} in ATS",
                online_count, ets2_players, ats_players
            ));
        }
    }

    fn refresh_local(&self) {
        let detection = detect::detect();
        let config = self.config();
        let paths = self.shared.paths.clone();
        let game = config.game;

        let install = config
            .game_path(game)
            .map(|path| detect::inspect_game_dir(game, path))
            .or_else(|| detection.game(game).cloned());

        let selected_proton_index = config
            .proton_path
            .as_ref()
            .and_then(|path| detection.proton_by_path(path))
            .or_else(|| detection.default_proton_index());
        let proton = selected_proton_index.map(|index| detection.protons[index].clone());

        let prefix = config
            .prefix_path
            .clone()
            .or_else(|| detection.steam_prefix(game))
            .unwrap_or_else(|| {
                paths
                    .data_dir
                    .join("prefix")
                    .join(game.app_id().to_string())
            });

        let mod_dir = config.mod_dir(&paths);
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

        self.ui.set_game(game.api_key().into());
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
        self.ui
            .set_effective_prefix(prefix.to_string_lossy().to_string().into());
        self.ui.set_steam_running(detection.steam_running);

        self.ui.set_mod_state(self.mod_state.get().label().into());
        self.ui.set_mod_ready(self.mod_state.get().installed());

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
        self.ui.set_proton_index(
            selected_proton_index
                .map(|index| index as i32)
                .unwrap_or(-1),
        );

        self.ui.set_settings_game_path(
            install
                .as_ref()
                .map(|install| install.path.to_string_lossy().to_string())
                .unwrap_or_default()
                .into(),
        );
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
        }

        self.detection.replace(detection);
        self.refresh_status();
    }

    fn refresh_status(&self) {
        let busy = self.shared.busy.load(Ordering::SeqCst);
        let running = self.shared.running.load(Ordering::SeqCst);
        let game_ready = self.ui.get_game_ready();
        let proton_index = self.ui.get_proton_index();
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
        if proton_index < 0 && game_ready {
            notices.push("No Proton runtime was found. Install Proton 9.0 through Steam.");
        }
        if proton_major >= 11 {
            notices.push(
                "Proton 11+ has known Steam IPC problems with TruckersMP; Proton 9 or 8 is recommended.",
            );
        }
        if !steam_running && game_ready {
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

        let (label, enabled, status) = if running {
            ("Stop game", true, "The game is running".to_string())
        } else if busy {
            ("Working…", false, "Please wait…".to_string())
        } else if !self.ui.get_game_ready() {
            (
                "Game not ready",
                false,
                "The Windows game build could not be located".to_string(),
            )
        } else if proton_index < 0 {
            (
                "No Proton found",
                false,
                "A Proton runtime is required to run the Windows game".to_string(),
            )
        } else {
            let label = match state {
                ModState::UpToDate => "Play",
                ModState::UpdateAvailable => "Update & Play",
                ModState::Missing => "Install & Play",
                ModState::Checking => {
                    if self.ui.get_mod_ready() {
                        "Play"
                    } else {
                        "Install & Play"
                    }
                }
                ModState::Unknown => {
                    if self.ui.get_mod_ready() {
                        "Play"
                    } else {
                        "Install & Play"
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
            (label, true, status)
        };

        if !busy {
            self.ui.set_status_line(status.into());
            if !running {
                self.ui.set_progress(-1.0);
            }
        }
        self.ui.set_primary_label(label.into());
        self.ui.set_primary_enabled(enabled);
        self.ui.set_busy(busy);
        self.ui.set_running(running);
    }

    fn start_background_checks(&self) {
        let tx = self.tx.clone();
        thread::spawn(move || match tmp::fetch_client_info() {
            Ok(info) => {
                let _ = tx.send(Event::ClientInfo(Ok(info)));
            }
            Err(error) => {
                let _ = tx.send(Event::ClientInfo(Err(format!("{error:#}"))));
            }
        });

        self.start_server_fetch();
        self.start_mod_check();
    }

    fn start_server_fetch(&self) {
        let tx = self.tx.clone();
        thread::spawn(move || match tmp::fetch_servers() {
            Ok(servers) => {
                let _ = tx.send(Event::Servers(servers));
            }
            Err(error) => {
                let _ = tx.send(Event::Log(format!(
                    "Could not load the server list: {error:#}"
                )));
            }
        });
    }

    fn start_mod_check(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        let config = self.config();
        let mod_dir = config.mod_dir(&self.shared.paths);
        let game = config.game;
        let core_present = tmp::local_mod_present(&mod_dir, game);
        if !core_present {
            self.mod_state.set(ModState::Missing);
            self.ui.set_mod_state(ModState::Missing.label().into());
            self.ui.set_mod_ready(false);
            self.refresh_status();
            return;
        }

        self.mod_state.set(ModState::Checking);
        self.ui.set_mod_state(ModState::Checking.label().into());
        self.ui.set_mod_ready(true);
        self.refresh_status();

        let tx = self.tx.clone();
        let shared = self.shared.clone();
        let generation = shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        thread::spawn(move || {
            let result = tmp::check(&mod_dir, |event: SyncEvent| {
                if !shared.busy.load(Ordering::SeqCst) {
                    let _ = tx.send(Event::Status {
                        text: event.status,
                        fraction: Some(event.fraction),
                    });
                }
            });
            if shared.generation.load(Ordering::SeqCst) != generation {
                // A download started or finished while we were checking; the
                // result describes an older directory state.
                return;
            }
            match result {
                Ok(check) => {
                    let state = if check.missing > 0 || check.outdated > 0 {
                        Event::ModState(ModState::UpdateAvailable)
                    } else {
                        Event::ModState(ModState::UpToDate)
                    };
                    let _ = tx.send(state);
                    if check.missing == 0 && check.outdated == 0 {
                        let _ = tx.send(Event::Log(
                            "TruckersMP client files are up to date".to_string(),
                        ));
                    } else {
                        let _ = tx.send(Event::Log(format!(
                            "Client check: {} missing, {} outdated file(s)",
                            check.missing, check.outdated
                        )));
                    }
                }
                Err(error) => {
                    let _ = tx.send(Event::ModState(ModState::Unknown));
                    let _ = tx.send(Event::Log(format!(
                        "Could not verify the client files: {error:#}"
                    )));
                }
            }
            let _ = tx.send(Event::Status {
                text: "Client check complete".to_string(),
                fraction: None,
            });
        });
    }

    fn primary_clicked(&self) {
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

    fn begin_sync(&self, then_play: bool) {
        if self.shared.busy.swap(true, Ordering::SeqCst) {
            return;
        }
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

    fn finish_sync(&self, result: std::result::Result<SyncOutcome, String>) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.busy.store(false, Ordering::SeqCst);
        self.ui.set_busy(false);
        match result {
            Ok(outcome) => {
                self.mod_state.set(ModState::UpToDate);
                self.ui.set_mod_state(ModState::UpToDate.label().into());
                self.ui.set_mod_ready(true);
                self.ui.set_progress(-1.0);
                let summary = if outcome.downloaded == 0 {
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
                        self.mod_state.set(ModState::Unknown);
                    }
                    self.ui.set_progress(-1.0);
                    self.launch_game();
                } else {
                    self.ui.set_progress(-1.0);
                    self.log(format!("Client update failed: {error}"));
                    if self.mod_state.get() == ModState::Checking {
                        self.mod_state.set(ModState::Unknown);
                        self.ui.set_mod_state(ModState::Unknown.label().into());
                    }
                    self.ui.set_status_line("Client update failed".into());
                    self.refresh_status();
                }
            }
        }
    }

    fn launch_game(&self) {
        if self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        if self.shared.busy.load(Ordering::SeqCst) {
            return;
        }
        let config = self.config();
        let paths = self.shared.paths.clone();
        let mod_dir = config.mod_dir(&paths);

        let resolved = match runtime::resolve(&config, &paths) {
            Ok(resolved) => resolved,
            Err(error) => {
                self.log(format!("Cannot start the game: {error:#}"));
                self.ui.set_status_line("Cannot start the game".into());
                self.refresh_status();
                return;
            }
        };

        let injector = match launch::prepare_injector(&paths.injector) {
            Ok(path) => path,
            Err(error) => {
                self.log(format!("Could not install the injector: {error:#}"));
                return;
            }
        };

        let options = resolved.launch_options(&config, mod_dir);
        self.last_options.replace(Some(options.clone()));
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

    fn finish_launch(&self, result: std::result::Result<Child, String>) {
        match result {
            Ok(mut child) => {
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
                self.ui.set_status_line("Could not start the game".into());
                self.log(format!("Could not start the game: {error}"));
                self.refresh_status();
            }
        }
    }

    fn stop_game(&self) {
        self.log("Stopping the game…");
        {
            let mut child = lock(&self.shared.child);
            if let Some(mut child) = child.take() {
                let _ = child.kill();
            }
        }
        self.shared.running.store(false, Ordering::SeqCst);
        self.ui.set_running(false);
        self.ui.set_busy(false);
        self.refresh_status();

        if let Some(options) = self.last_options.borrow().clone() {
            thread::spawn(move || {
                // The child kill above is the best-effort fallback.
                let _ = launch::kill_wine(&options);
            });
        }
    }

    fn select_game(&self, value: &str) {
        let Some(game) = Game::parse(value) else {
            return;
        };
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.log("Finish the current operation before switching games");
            return;
        }
        {
            let mut config = lock(&self.shared.config);
            if config.game == game {
                return;
            }
            config.game = game;
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.save_config();
        self.mod_game.set(None);
        self.ui.set_page(0);
        self.refresh_local();
        self.start_mod_check();
        self.log(format!("Switched to {}", game.display_name()));
    }

    fn select_proton(&self, index: i32) {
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
        {
            let mut config = lock(&self.shared.config);
            config.proton_path = Some(proton.directory.clone());
        }
        self.save_config();
        self.refresh_local();
        self.log(format!("Selected Proton: {}", proton.name));
    }

    fn select_rendering(&self, index: i32) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        let rendering = crate::model::Rendering::from_index(index);
        {
            let mut config = lock(&self.shared.config);
            config.rendering = rendering;
        }
        self.save_config();
        self.refresh_local();
        self.log(format!("Rendering backend: {}", rendering.label()));
    }

    fn set_overlay(&self, enabled: bool) {
        {
            let mut config = lock(&self.shared.config);
            config.enable_overlay = enabled;
        }
        self.ui.set_overlay_enabled(enabled);
        self.save_config();
    }

    fn save_settings(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            self.log("Cannot change settings while the launcher is busy");
            return;
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        let game_path = self.ui.get_settings_game_path().to_string();
        let prefix = self.ui.get_settings_prefix().to_string();
        let mod_dir = self.ui.get_settings_mod_dir().to_string();
        let extra_args = self.ui.get_settings_extra_args().to_string();
        let rendering = crate::model::Rendering::from_index(self.ui.get_rendering_index());

        {
            let mut config = lock(&self.shared.config);
            let current_game = config.game;
            config.set_game_path(
                current_game,
                if game_path.trim().is_empty() {
                    None
                } else {
                    Some(PathBuf::from(game_path.trim()))
                },
            );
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
            config.enable_overlay = self.ui.get_overlay_enabled();
        }
        self.save_config();
        self.refresh_local();
        self.log("Settings saved");
        self.start_mod_check();
    }

    fn detect_paths(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut config = lock(&self.shared.config);
            let game = config.game;
            config.set_game_path(game, None);
            config.prefix_path = None;
            config.proton_path = None;
        }
        self.save_config();
        self.refresh_local();
        self.log("Reset paths to automatic detection");
    }

    fn reset_paths(&self) {
        if self.shared.busy.load(Ordering::SeqCst) || self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut config = lock(&self.shared.config);
            config.ets2_path = None;
            config.ats_path = None;
            config.prefix_path = None;
            config.mod_dir = None;
            config.proton_path = None;
        }
        self.save_config();
        self.refresh_local();
        self.log("Reset all path overrides");
    }

    fn open_url(&self, url: &str) {
        if !url.starts_with("https://") {
            return;
        }
        if let Err(error) = Command::new("xdg-open").arg(url).spawn() {
            self.log(format!("Could not open {url}: {error}"));
        }
    }
}

fn spawn_reader<R: Read + Send + 'static>(tx: Sender<Event>, reader: R) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buffer);
                    let line = line.trim_end();
                    if !line.is_empty() {
                        let _ = tx.send(Event::Log(line.to_string()));
                    }
                }
                Err(_) => break,
            }
        }
    });
}

fn spawn_waiter(shared: Arc<Shared>, tx: Sender<Event>) {
    thread::spawn(move || {
        loop {
            let status = {
                let mut child = lock(&shared.child);
                match child.as_mut() {
                    Some(child) => child.try_wait(),
                    None => break,
                }
            };
            match status {
                Ok(Some(status)) => {
                    shared.running.store(false, Ordering::SeqCst);
                    *lock(&shared.child) = None;
                    let _ = tx.send(Event::Running(false));
                    let _ = tx.send(Event::Log(format!("Game exited ({status})")));
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(300)),
                Err(error) => {
                    shared.running.store(false, Ordering::SeqCst);
                    let _ = tx.send(Event::Log(format!(
                        "Lost track of the game process: {error}"
                    )));
                    let _ = tx.send(Event::Running(false));
                    break;
                }
            }
        }
    });
}
