//! Slint UI: window setup, shared runtime state and event-loop actions.

mod actions;
mod events;
mod state;
mod workers;

use std::cell::{Cell, RefCell};
use std::os::unix::process::CommandExt;
use std::process::Child;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use slint::{ComponentHandle, Timer};

use crate::config::{AppPaths, Config};
use crate::detect::Detection;
use crate::launch::LaunchOptions;
use crate::model::Game;
use crate::tmp::{self, Server, SyncOutcome};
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
    pub(super) fn label(self) -> &'static str {
        match self {
            ModState::Unknown => "Unknown",
            ModState::Checking => "Checking…",
            ModState::Missing => "Not installed",
            ModState::UpdateAvailable => "Update required",
            ModState::UpToDate => "Up to date",
        }
    }

    pub(super) fn installed(self) -> bool {
        !matches!(self, ModState::Missing)
    }
}

fn game_kind(game: Game) -> GameKind {
    match game {
        Game::Ets2 => GameKind::Ets2,
        Game::Ats => GameKind::Ats,
    }
}

fn game_from_kind(kind: GameKind) -> Option<Game> {
    match kind {
        GameKind::Ets2 => Some(Game::Ets2),
        GameKind::Ats => Some(Game::Ats),
        GameKind::Other => None,
    }
}

fn server_game_kind(game: &str) -> GameKind {
    if game.eq_ignore_ascii_case("ets2") {
        GameKind::Ets2
    } else if game.eq_ignore_ascii_case("ats") {
        GameKind::Ats
    } else {
        GameKind::Other
    }
}

/// Map the legacy `TRUCKERSMP_LINUX_PAGE` index to a page, keeping the
/// previous clamping behaviour for out-of-range values.
fn page_from_index(index: i32) -> AppPage {
    match index.clamp(0, 3) {
        0 => AppPage::Home,
        1 => AppPage::Servers,
        2 => AppPage::Settings,
        _ => AppPage::Logs,
    }
}

/// Map the legacy `TRUCKERSMP_LINUX_FILTER` index to a server filter.
fn server_filter_from_index(index: i32) -> ServerFilter {
    match index.clamp(0, 2) {
        0 => ServerFilter::All,
        1 => ServerFilter::Ets2,
        _ => ServerFilter::Ats,
    }
}

struct Shared {
    paths: AppPaths,
    config: Mutex<Arc<Config>>,
    busy: AtomicBool,
    running: AtomicBool,
    /// Set while a detached `kill_wine` call is still winding the game down.
    stopping: AtomicBool,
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
    Servers(std::result::Result<Vec<Server>, String>),
    ClientInfo(std::result::Result<tmp::ClientInfo, String>),
    SyncFinished(std::result::Result<SyncOutcome, String>),
    Launched(std::result::Result<Child, String>),
    Stopped,
}

struct AppUi {
    ui: AppWindow,
    shared: Arc<Shared>,
    detection: RefCell<Detection>,
    remote: RefCell<Option<tmp::ClientInfo>>,
    mod_state: Cell<ModState>,
    mod_game: Cell<Option<Game>>,
    /// The game path `refresh_local` filled in automatically. It is only
    /// persisted when the user actually edits the field.
    settings_game_path_auto: RefCell<Option<String>>,
    /// A message such as "Client update failed" that must survive subsequent
    /// `refresh_status` calls until the next user action replaces it.
    status_override: RefCell<Option<String>>,
    client_info_in_flight: Cell<bool>,
    servers_in_flight: Cell<bool>,
    pending_play: Cell<bool>,
    last_options: RefCell<Option<Arc<LaunchOptions>>>,
    last_steam_check: Cell<Instant>,
    activity: RefCell<String>,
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
        config: Mutex::new(Arc::new(config)),
        busy: AtomicBool::new(false),
        running: AtomicBool::new(false),
        stopping: AtomicBool::new(false),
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
        settings_game_path_auto: RefCell::new(None),
        status_override: RefCell::new(None),
        client_info_in_flight: Cell::new(false),
        servers_in_flight: Cell::new(false),
        pending_play: Cell::new(false),
        last_options: RefCell::new(None),
        last_steam_check: Cell::new(Instant::now()),
        activity: RefCell::new(String::new()),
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
        app.ui.set_page(page_from_index(page));
    }
    if let Ok(filter) = std::env::var("TRUCKERSMP_LINUX_FILTER")
        && let Ok(filter) = filter.parse::<i32>()
    {
        app.ui.set_server_filter(server_filter_from_index(filter));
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
