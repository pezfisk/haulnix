use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::detect;
use crate::tmp::{self, Server};

use super::*;

impl AppUi {
    pub(super) fn wire_callbacks(self: &Rc<Self>) {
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
                app.select_game(value);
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
                app.clear_activity();
            }
        });
        let app = weak;
        self.ui.on_open_url(move |url| {
            if let Some(app) = app.upgrade() {
                app.open_url(url.as_str());
            }
        });
    }

    pub(super) fn start_timer(self: &Rc<Self>) {
        let timer = Timer::default();
        let app = Rc::downgrade(self);
        timer.start(TimerMode::Repeated, Duration::from_millis(80), move || {
            if let Some(app) = app.upgrade() {
                app.tick();
            }
        });
        *self.timer.borrow_mut() = Some(timer);
    }

    pub(super) fn tick(&self) {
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

    pub(super) fn handle_event(&self, event: Event) {
        match event {
            Event::Log(line) => self.log(line),
            Event::Status { text, fraction } => {
                // A transient error must not be replaced by an unrelated
                // status event from a background worker.
                if self.status_override.borrow().is_none() {
                    self.ui.set_status_line(text.into());
                    match fraction {
                        Some(fraction) => self.ui.set_progress(fraction),
                        None => self.ui.set_progress(-1.0),
                    }
                }
            }
            Event::Running(running) => {
                self.shared.running.store(running, Ordering::SeqCst);
                self.ui.set_running(running);
                if !running && !self.shared.stopping.load(Ordering::SeqCst) {
                    self.shared.busy.store(false, Ordering::SeqCst);
                    self.ui.set_busy(false);
                    self.ui.set_progress(-1.0);
                }
                self.refresh_status();
            }
            Event::ModState(state) => {
                self.show_mod_state(state);
                self.refresh_status();
            }
            Event::Servers(result) => {
                self.servers_in_flight.set(false);
                match result {
                    Ok(servers) => self.apply_servers(servers),
                    Err(error) => {
                        self.log(format!("Could not load the server list: {error}"));
                        self.refresh_status();
                    }
                }
            }
            Event::ClientInfo(result) => {
                self.client_info_in_flight.set(false);
                match result {
                    Ok(info) => self.apply_client_info(info),
                    Err(error) => {
                        self.log(format!("Could not query the TruckersMP API: {error}"));
                        self.refresh_status();
                    }
                }
            }
            Event::SyncFinished(result) => self.finish_sync(result),
            Event::Launched(result) => self.finish_launch(result),
            Event::Stopped => self.finish_stop(),
        }
    }

    pub(super) fn apply_client_info(&self, info: tmp::ClientInfo) {
        let game = self.config().game;
        self.ui.set_client_version(info.name.clone().into());
        self.ui
            .set_supported_version(info.supported_version(game).to_string().into());
        self.ui.set_version_known(true);
        self.log(format!(
            "TruckersMP client {} supports {} {}",
            info.name,
            game.short_name(),
            info.supported_version(game)
        ));
        self.remote.replace(Some(info));
        self.refresh_status();
    }

    pub(super) fn apply_servers(&self, servers: Vec<Server>) {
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
                    kind: server_game_kind(&server.game),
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
}
