//! Command-line parsing and help text.

use anyhow::{Context, Result, bail};

use crate::model::Game;

pub(crate) enum Action {
    Ui,
    Check,
    Update,
    Launch,
    Help,
    Version,
}

pub(crate) struct Arguments {
    pub(crate) action: Action,
    pub(crate) game: Option<Game>,
    pub(crate) dry_run: bool,
}

pub(crate) fn parse_arguments() -> Result<Arguments> {
    let mut action = Action::Ui;
    let mut game = None;
    let mut dry_run = false;
    let mut args = std::env::args().skip(1);

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--check" | "--doctor" | "doctor" => action = Action::Check,
            "--update" => action = Action::Update,
            "--launch" | "start" => action = Action::Launch,
            "--dry-run" => {
                dry_run = true;
                if matches!(action, Action::Ui) {
                    action = Action::Launch;
                }
            }
            "--help" | "-h" => action = Action::Help,
            "--version" | "-V" => action = Action::Version,
            "--game" | "-g" => {
                let value = args.next().context("--game needs a value (ets2 or ats)")?;
                game = Some(Game::parse(&value).context("game must be ets2 or ats")?);
            }
            other => {
                if let Some(value) = other.strip_prefix("--game=") {
                    game = Some(Game::parse(value).context("game must be ets2 or ats")?);
                } else {
                    bail!("unknown argument '{other}' (try --help)");
                }
            }
        }
    }

    Ok(Arguments {
        action,
        game,
        dry_run,
    })
}
pub(crate) fn print_help() {
    println!(
        "truckersmp-linux {version}

A native Linux launcher for TruckersMP.

USAGE:
    truckersmp-linux [OPTIONS]

OPTIONS:
    -g, --game <ets2|ats>   Select the game (default: saved setting or ETS2)
        --check             Print installation diagnostics and exit
        --update            Install or update the TruckersMP client and exit
        --launch            Update the client, start the game and wait
        --dry-run           With --launch, print the Proton command, environment and exit
    -h, --help              Show this help
    -V, --version           Show the version

ENVIRONMENT:
    STEAM_ROOT              Use this Steam installation instead of auto-detection

Without an action the graphical launcher is opened. The Windows build of the
game must be installed through Steam Play, and Proton 9 or 8 is recommended.

The launcher downloads the official TruckersMP client files, injects the core
DLL with a small bundled Windows helper, and starts the game through Proton.
TruckersMP account login happens inside the game.",
        version = env!("CARGO_PKG_VERSION")
    );
}
