use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crate::tmp::{self, SyncEvent};

use super::*;

impl AppUi {
    pub(super) fn start_background_checks(&self) {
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

    pub(super) fn start_server_fetch(&self) {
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

    pub(super) fn start_mod_check(&self) {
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
}
pub(super) fn spawn_reader<R: Read + Send + 'static>(tx: Sender<Event>, reader: R) {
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

pub(super) fn spawn_waiter(shared: Arc<Shared>, tx: Sender<Event>) {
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
