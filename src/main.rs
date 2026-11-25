mod cli;
mod config;
mod detect;
mod launch;
mod model;
mod runtime;
mod tmp;
mod ui;
mod util;

use anyhow::{Context, Result, bail};
use std::process::Stdio;

use crate::cli::{Action, parse_arguments, print_help};
use crate::config::{AppPaths, Config};
use crate::model::Game;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let arguments = parse_arguments()?;

    match arguments.action {
        Action::Help => {
            print_help();
            Ok(())
        }
        Action::Version => {
            println!("truckersmp-linux {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Action::Ui => ui::run(arguments.game),
        Action::Check => {
            check(arguments.game)?;
            Ok(())
        }
        Action::Update => {
            let (paths, config) = load(arguments.game)?;
            update(&paths, &config)?;
            Ok(())
        }
        Action::Launch => {
            let (paths, config) = load(arguments.game)?;
            if arguments.dry_run {
                print_command(&paths, &config)?;
            } else {
                let mod_dir = config.mod_dir(&paths);
                let core_present = tmp::local_mod_present(&mod_dir, config.game);
                match update(&paths, &config) {
                    Ok(()) => {}
                    Err(error) if core_present => {
                        eprintln!(
                            "warning: client update failed ({error:#}); starting the installed client"
                        );
                    }
                    Err(error) => return Err(error),
                }
                start(&paths, &config)?;
            }
            Ok(())
        }
    }
}

fn load(game: Option<Game>) -> Result<(AppPaths, Config)> {
    let paths = AppPaths::new()?;
    let mut config = Config::load(&paths.config_file);
    if let Some(game) = game {
        config.game = game;
    }
    Ok((paths, config))
}

fn check(game: Option<Game>) -> Result<()> {
    let (paths, config) = load(game)?;
    let detection = detect::detect();
    let game = config.game;

    println!("TruckersMP Linux {}", env!("CARGO_PKG_VERSION"));
    println!("Data directory: {}", paths.data_dir.display());
    println!("Configuration: {}", paths.config_file.display());
    println!();

    match &detection.steam {
        Some(steam) => {
            println!("Steam root: {}", steam.root.display());
            if steam.flatpak {
                println!("Steam installation: Flatpak (com.valvesoftware.Steam)");
            }
            if steam.roots.len() > 1 {
                println!("Other Steam roots:");
                for root in steam.roots.iter().skip(1) {
                    println!("  {}", root.display());
                }
            }
            println!("Steam running: {}", yes_no(detection.steam_running));
            println!("Libraries:");
            for library in &steam.libraries {
                println!("  {}", library.display());
            }
        }
        None => println!("Steam: NOT FOUND"),
    }
    println!();

    for candidate in Game::ALL {
        match detection.game(candidate) {
            Some(install) => {
                println!(
                    "{}: {} (Windows build: {}{})",
                    candidate.short_name(),
                    install.path.display(),
                    yes_no(install.windows_ready),
                    install
                        .build_id
                        .as_ref()
                        .map(|build| format!(", build {build}"))
                        .unwrap_or_default()
                );
            }
            None => println!("{}: not found", candidate.short_name()),
        }
    }
    println!();

    println!("Proton installations:");
    if detection.protons.is_empty() {
        println!("  none found");
    }
    let recommended = detection.default_proton_index();
    for (index, proton) in detection.protons.iter().enumerate() {
        println!(
            "  {}{}  ({})",
            if Some(index) == recommended {
                "* "
            } else {
                "  "
            },
            proton.name,
            proton.version
        );
    }
    println!();

    let mod_dir = config.mod_dir(&paths);
    println!("TruckersMP client directory: {}", mod_dir.display());
    let core = mod_dir.join(game.core_dll());
    if core.is_file() {
        println!(
            "{} core DLL: yes ({})",
            game.short_name(),
            if launch::is_pe64(&core) {
                "valid 64-bit PE"
            } else {
                "INVALID - reinstall the client"
            }
        );
    } else {
        println!("{} core DLL: no", game.short_name());
    }
    if let Some(prefix) = detection.steam_prefix(game) {
        println!("Game Steam prefix: {}", prefix.display());
    }

    Ok(())
}

fn update(paths: &AppPaths, config: &Config) -> Result<()> {
    let mod_dir = config.mod_dir(paths);
    println!("Updating the TruckersMP client in {}", mod_dir.display());
    let mut last = String::new();
    let outcome = tmp::sync(&mod_dir, |event| {
        if event.status != last {
            println!("{:>5.1}%  {}", event.fraction * 100.0, event.status);
            last = event.status;
        }
    })?;
    println!(
        "Done: {} files, {} up to date, {} downloaded ({})",
        outcome.total,
        outcome.up_to_date,
        outcome.downloaded,
        util::human_bytes(outcome.bytes)
    );
    Ok(())
}

fn start(paths: &AppPaths, config: &Config) -> Result<()> {
    let resolved = runtime::resolve(config, paths)?;
    let injector = launch::prepare_injector(&paths.injector)?;
    let mod_dir = config.mod_dir(paths);
    let options = resolved.launch_options(config, mod_dir);
    println!("Ensuring the native Direct3D shader compiler…");
    launch::ensure_native_d3dcompiler(&options, &paths.data_dir.join("dlls"))?;
    let mut command = launch::build_command(&options, &injector)?;
    println!("{}", launch::describe(&options, &injector)?);
    if options.flatpak {
        launch::stop_flatpak_steam();
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let status = command.status().context("could not start Proton")?;
    if !status.success() {
        bail!("Proton exited with {status}");
    }
    Ok(())
}

fn print_command(paths: &AppPaths, config: &Config) -> Result<()> {
    let resolved = runtime::resolve(config, paths)?;
    let injector = launch::prepare_injector(&paths.injector)?;
    let mod_dir = config.mod_dir(paths);
    let options = resolved.launch_options(config, mod_dir);
    if resolved.flatpak {
        launch::prepare_flatpak_helper(&launch::flatpak_helper_path(&injector))?;
    }
    println!("{}", launch::describe(&options, &injector)?);
    println!();
    println!(
        "STEAM_COMPAT_CLIENT_INSTALL_PATH={}",
        resolved.steam_root.display()
    );
    println!("STEAM_COMPAT_DATA_PATH={}", resolved.prefix.display());
    println!("SteamAppId={}", config.game.app_id());
    println!("SteamGameId={}", config.game.app_id());
    Ok(())
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
