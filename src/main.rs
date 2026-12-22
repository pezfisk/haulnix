mod cli;
mod config;
mod detect;
mod host;
mod launch;
mod lock;
mod model;
mod mods;
mod portal;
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
            println!("haulnix {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Action::Ui => {
            let paths = AppPaths::new()?;
            let _lock = acquire_lock(&paths)?;
            ui::run(arguments.game)
        }
        Action::Check => {
            check(arguments.game)?;
            Ok(())
        }
        Action::Update => {
            let paths = AppPaths::new()?;
            let _lock = acquire_lock(&paths)?;
            let config = load_config(&paths, arguments.game);
            update(&paths, &config)?;
            Ok(())
        }
        Action::Launch => {
            let paths = AppPaths::new()?;
            let _lock = acquire_lock(&paths)?;
            let config = load_config(&paths, arguments.game);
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
    let config = load_config(&paths, game);
    Ok((paths, config))
}

fn load_config(paths: &AppPaths, game: Option<Game>) -> Config {
    let mut config = Config::load(&paths.config_file);
    if let Some(game) = game {
        config.game = game;
    }
    config
}

/// Takes the launcher's inter-process lock for actions that mutate files.
fn acquire_lock(paths: &AppPaths) -> Result<lock::ProcessLock> {
    lock::ProcessLock::acquire(&paths.data_dir)
}

fn check(game: Option<Game>) -> Result<()> {
    let (paths, config) = load(game)?;
    let detection = detect::detect();
    let game = config.game;
    let install = selected_install(&config, &detection, game);

    println!("Haulnix {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Sandbox: {}",
        if host::is_flatpak() {
            "Flatpak"
        } else {
            "none"
        }
    );
    if host::is_flatpak() {
        let ok = host::wrap(std::process::Command::new("true"))
            .status()
            .is_ok_and(|status| status.success());
        println!(
            "Host command access: {}",
            if ok {
                "ok"
            } else {
                "denied (needs org.freedesktop.Flatpak)"
            }
        );
    }
    println!("Data directory: {}", paths.data_dir.display());
    println!("Configuration: {}", paths.config_file.display());
    println!("Selected game: {}", game.display_name());
    println!();

    match &detection.steam {
        Some(steam) => {
            let selected_root = install
                .as_ref()
                .map(|install| steam.root_for_path(&install.path))
                .unwrap_or_else(|| steam.root.clone());
            let flatpak = detect::Steam::is_flatpak_root(&selected_root);
            println!("Steam root: {}", selected_root.display());
            println!(
                "Steam installation: {}",
                if flatpak {
                    "Flatpak (com.valvesoftware.Steam)"
                } else {
                    "native"
                }
            );
            if let Some(explicit) = &steam.explicit_root {
                println!("STEAM_ROOT override: {}", explicit.display());
            }
            if steam.roots.len() > 1 {
                println!("Other Steam roots:");
                for root in steam.roots.iter().filter(|root| **root != selected_root) {
                    println!("  {}", root.display());
                }
            }
            println!("Steam running: {}", yes_no(detection.steam_running));
            println!("Libraries:");
            for library in &steam.libraries {
                println!(
                    "  {}{}  (root: {})",
                    if library.root == selected_root {
                        "* "
                    } else {
                        "  "
                    },
                    library.path.display(),
                    library.root.display()
                );
            }
        }
        None => println!("Steam: NOT FOUND"),
    }
    println!();

    for candidate in Game::ALL {
        let configured = config.game_path(candidate);
        let install = selected_install(&config, &detection, candidate);
        match install {
            Some(install) => {
                println!(
                    "{}: {} (Windows build: {}{}{})",
                    candidate.short_name(),
                    install.path.display(),
                    yes_no(install.windows_ready),
                    install
                        .build_id
                        .as_ref()
                        .map(|build| format!(", build {build}"))
                        .unwrap_or_default(),
                    if configured.is_some() {
                        ", configured path"
                    } else {
                        ", detected"
                    }
                );
            }
            None if configured.is_some() => {
                println!(
                    "{}: configured path does not exist: {}",
                    candidate.short_name(),
                    configured.unwrap().display()
                );
                if let Some(detected) = detection.game(candidate) {
                    println!(
                        "  detected installation (override is not usable): {}",
                        detected.path.display()
                    );
                }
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
    if let Some(path) = &config.proton_path {
        match detect::proton_from_directory(path) {
            Some(proton) => println!(
                "Selected Proton path: {} ({}, {})",
                path.display(),
                proton.name,
                proton.version
            ),
            None => println!(
                "Selected Proton path: {} (no Proton installation found there)",
                path.display()
            ),
        }
    }
    if let Some(index) = recommended {
        println!("Recommended Proton: {}", detection.protons[index].name);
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

    let install_path = install.as_ref().map(|install| install.path.as_path());
    let (prefix, source) = if let Some(prefix) = &config.prefix_path {
        (prefix.clone(), "configured override")
    } else if let Some(prefix) = detection.steam_prefix_for(game, install_path) {
        (prefix, "Steam compatdata")
    } else {
        (
            paths
                .data_dir
                .join("prefix")
                .join(game.app_id().to_string()),
            "launcher default",
        )
    };
    println!("Effective Proton prefix: {} ({source})", prefix.display());
    println!(
        "STEAM_COMPAT_DATA_PATH: {}",
        launch::prefix_parent(&prefix).display()
    );

    let location = mods::resolve(&config, game, &prefix, install_path);
    println!("Game mod directory: {}", location.mod_dir.display());
    if let Some(version) = &location.game_version {
        println!("Game version (game.log.txt): {version}");
    }
    if !location.available() {
        println!("  (the prefix has not been created yet; run the game once through Steam)");
    }

    Ok(())
}

fn selected_install(
    config: &Config,
    detection: &detect::Detection,
    game: Game,
) -> Option<detect::GameInstall> {
    match config.game_path(game) {
        Some(path) if path.is_dir() => Some(detect::inspect_game_dir(game, path)),
        Some(_) => None,
        None => detection.game(game).cloned(),
    }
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
        "Done: {} files, {} up to date, {} downloaded ({}){}",
        outcome.total,
        outcome.up_to_date,
        outcome.downloaded,
        util::human_bytes(outcome.bytes),
        if outcome.archived > 0 {
            format!(
                ", {} obsolete file(s) archived under .haulnix-obsolete/",
                outcome.archived
            )
        } else {
            String::new()
        }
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
    if let Some(app) = &options.companion_app {
        println!("Starting companion app: {}", app.display());
    }
    launch::start_companion(&options, |wait| {
        println!("Waiting {wait}s for the companion app…");
    })?;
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

    let environment = launch::launch_environment(&options);
    for name in environment.removed() {
        println!("unset {name}");
    }
    for (name, value) in environment.variables() {
        println!("{name}={}", shell_words::quote(value));
    }
    Ok(())
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
