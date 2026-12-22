//! Slint UI: window setup, shared runtime state and event-loop actions.

mod actions;
mod changelog;
mod events;
mod setup;
mod state;
mod workers;

use std::cell::{Cell, RefCell};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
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
use crate::mods;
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

/// Map the legacy `HAULNIX_PAGE` index to a page, keeping the
/// previous clamping behaviour for out-of-range values.
fn page_from_index(index: i32) -> AppPage {
    match index.clamp(0, 6) {
        0 => AppPage::Home,
        1 => AppPage::Servers,
        2 => AppPage::Settings,
        3 => AppPage::Logs,
        4 => AppPage::Mods,
        5 => AppPage::Setup,
        _ => AppPage::Changelog,
    }
}

/// Map the legacy `HAULNIX_FILTER` index to a server filter.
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

/// How long one request may hold the in-flight guard. After this a new
/// refresh is allowed through so a hung worker cannot block refreshes
/// forever; the stale reply is then ignored by its request id.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RequestId(u64);

#[derive(Clone, Copy, Debug)]
struct InFlight {
    id: RequestId,
    started: Instant,
}

/// Sequencing state for one kind of asynchronous refresh (client info or the
/// server list).
///
/// At most one request is outstanding at a time, so rapid clicks cannot spawn
/// unbounded threads. Each request gets a monotonically increasing id that
/// travels with its event, and handlers only accept the reply whose id is
/// still current. The guard expires after [`REQUEST_TIMEOUT`] so a single hung
/// request does not block later refreshes; clearing the guard is also bound to
/// the id so an older reply cannot release a newer request.
#[derive(Debug, Default)]
struct RequestTracker {
    next_id: Cell<u64>,
    in_flight: Cell<Option<InFlight>>,
}

impl RequestTracker {
    /// Start a new request, or return `None` while a fresh request is still
    /// outstanding.
    fn begin(&self, now: Instant) -> Option<RequestId> {
        if let Some(in_flight) = self.in_flight.get()
            && now.duration_since(in_flight.started) < REQUEST_TIMEOUT
        {
            return None;
        }
        let id = RequestId(self.next_id.get().wrapping_add(1));
        self.next_id.set(id.0);
        self.in_flight.set(Some(InFlight { id, started: now }));
        Some(id)
    }

    /// Whether `id` is still the request whose reply the UI should apply.
    fn is_current(&self, id: RequestId) -> bool {
        self.in_flight
            .get()
            .is_some_and(|in_flight| in_flight.id == id)
    }

    /// Release the in-flight guard, but only for the current request. A stale
    /// reply must not clear the guard of a newer request.
    fn finish(&self, id: RequestId) {
        if self.is_current(id) {
            self.in_flight.set(None);
        }
    }
}

enum Event {
    Log(String),
    Status {
        text: String,
        fraction: Option<f32>,
    },
    Running(bool),
    ModState(ModState),
    Servers {
        id: RequestId,
        result: std::result::Result<Vec<Server>, String>,
    },
    ClientInfo {
        id: RequestId,
        result: std::result::Result<tmp::ClientInfo, String>,
    },
    SyncFinished(std::result::Result<SyncOutcome, String>),
    Launched {
        result: std::result::Result<Child, String>,
        singleplayer: bool,
    },
    Stopped,
    ModFilePicked(Option<PathBuf>),
    CompanionFilePicked(Option<PathBuf>),
    ModProgress {
        text: String,
        fraction: f32,
    },
    ModInstalled(std::result::Result<mods::InstallOutcome, String>),
    ModUninstalled(std::result::Result<mods::UninstallOutcome, String>),
}

struct AppUi {
    ui: AppWindow,
    shared: Arc<Shared>,
    detection: RefCell<Detection>,
    remote: RefCell<Option<tmp::ClientInfo>>,
    mod_state: Cell<ModState>,
    mod_game: Cell<Option<Game>>,
    /// The client directory the current `mod_state` was computed for.
    mod_dir: RefCell<Option<PathBuf>>,
    /// The game version read from `game.log.txt`, when the game has run.
    game_version: RefCell<Option<String>>,
    /// The game path `refresh_local` filled in automatically. It is only
    /// persisted when the user actually edits the field.
    settings_game_path_auto: RefCell<Option<String>>,
    /// A message such as "Client update failed" that must survive subsequent
    /// `refresh_status` calls until the next user action replaces it.
    status_override: RefCell<Option<String>>,
    client_info_requests: RequestTracker,
    server_requests: RequestTracker,
    pending_play: Cell<bool>,
    /// The step the setup guide should open on (first unfinished check).
    setup_next_step: Cell<i32>,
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
        mod_dir: RefCell::new(None),
        game_version: RefCell::new(None),
        settings_game_path_auto: RefCell::new(None),
        status_override: RefCell::new(None),
        client_info_requests: RequestTracker::default(),
        server_requests: RequestTracker::default(),
        pending_play: Cell::new(false),
        setup_next_step: Cell::new(0),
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
    app.ui.set_changelog_lines(changelog::lines());
    app.log(format!("Haulnix {} starting", env!("CARGO_PKG_VERSION")));
    app.log(format!("Data directory: {}", paths.data_dir.display()));

    app.refresh_local();
    app.wire_callbacks();
    app.start_timer();
    app.start_background_checks();

    if !app.config().onboarding_completed {
        app.open_setup();
    }
    if let Ok(page) = std::env::var("HAULNIX_PAGE")
        && let Ok(page) = page.parse::<i32>()
    {
        app.ui.set_page(page_from_index(page));
    }
    if let Ok(filter) = std::env::var("HAULNIX_FILTER")
        && let Ok(filter) = filter.parse::<i32>()
    {
        app.ui.set_server_filter(server_filter_from_index(filter));
    }

    #[cfg(debug_assertions)]
    if std::env::var_os("HAULNIX_AUTOPLAY").is_some() {
        app.autoplay_at
            .set(Some(Instant::now() + std::time::Duration::from_secs(3)));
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        AppPage, GameKind, REQUEST_TIMEOUT, RequestTracker, ServerFilter, game_from_kind,
        game_kind, page_from_index, server_filter_from_index, server_game_kind,
    };

    #[test]
    fn rapid_repeats_do_not_start_a_second_request() {
        let tracker = RequestTracker::default();
        let now = Instant::now();
        let first = tracker.begin(now).expect("first request starts");
        assert!(tracker.is_current(first));
        assert!(tracker.begin(now + Duration::from_millis(1)).is_none());
    }

    #[test]
    fn a_stale_reply_cannot_clear_or_replace_a_newer_request() {
        let tracker = RequestTracker::default();
        let start = Instant::now();
        let first = tracker.begin(start).expect("first request starts");
        let second = tracker
            .begin(start + REQUEST_TIMEOUT)
            .expect("a timed-out request no longer blocks refreshes");
        assert_ne!(first, second);
        assert!(!tracker.is_current(first));
        assert!(tracker.is_current(second));

        // The older reply must be ignored and must not release the guard.
        tracker.finish(first);
        assert!(tracker.is_current(second));
        assert!(tracker.begin(start + REQUEST_TIMEOUT).is_none());

        tracker.finish(second);
        assert!(!tracker.is_current(second));
        assert!(tracker.begin(start + REQUEST_TIMEOUT).is_some());
    }

    #[test]
    fn the_timeout_alone_does_not_invalidate_the_current_request() {
        let tracker = RequestTracker::default();
        let start = Instant::now();
        let id = tracker.begin(start).expect("request starts");
        assert!(tracker.is_current(id));
    }

    #[test]
    fn maps_games_pages_and_filters() {
        use crate::model::Game;

        assert_eq!(game_kind(Game::Ets2), GameKind::Ets2);
        assert_eq!(game_kind(Game::Ats), GameKind::Ats);
        assert_eq!(game_from_kind(GameKind::Ets2), Some(Game::Ets2));
        assert_eq!(game_from_kind(GameKind::Ats), Some(Game::Ats));
        assert_eq!(game_from_kind(GameKind::Other), None);

        assert_eq!(server_game_kind("ETS2"), GameKind::Ets2);
        assert_eq!(server_game_kind("ats"), GameKind::Ats);
        assert_eq!(server_game_kind("other"), GameKind::Other);

        assert_eq!(page_from_index(-10), AppPage::Home);
        assert_eq!(page_from_index(1), AppPage::Servers);
        assert_eq!(page_from_index(2), AppPage::Settings);
        assert_eq!(page_from_index(3), AppPage::Logs);
        assert_eq!(page_from_index(4), AppPage::Mods);
        assert_eq!(page_from_index(5), AppPage::Setup);
        assert_eq!(page_from_index(6), AppPage::Changelog);
        assert_eq!(page_from_index(99), AppPage::Changelog);

        assert_eq!(server_filter_from_index(-1), ServerFilter::All);
        assert_eq!(server_filter_from_index(1), ServerFilter::Ets2);
        assert_eq!(server_filter_from_index(2), ServerFilter::Ats);
        assert_eq!(server_filter_from_index(99), ServerFilter::Ats);
    }
}
