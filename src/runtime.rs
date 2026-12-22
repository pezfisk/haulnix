use anyhow::{Context, Result, bail};
use std::path::PathBuf;

use crate::config::{AppPaths, Config};
use crate::detect::{self, GameInstall, Proton};
use crate::launch::LaunchOptions;

#[derive(Clone, Debug)]
pub struct Resolved {
    pub install: GameInstall,
    pub proton: Proton,
    pub prefix: PathBuf,
    pub steam_root: PathBuf,
    pub flatpak: bool,
}

impl Resolved {
    pub fn launch_options(&self, config: &Config, mod_dir: PathBuf) -> LaunchOptions {
        LaunchOptions {
            proton: self.proton.clone(),
            game: config.game,
            game_dir: self.install.path.clone(),
            mod_dir,
            prefix: self.prefix.clone(),
            steam_root: self.steam_root.clone(),
            flatpak: self.flatpak,
            rendering: config.rendering,
            extra_args: config.extra_args.clone(),
            enable_overlay: config.enable_overlay,
            gamemode: config.gamemode,
            mangohud: config.mangohud,
            companion_app: config.companion_app.clone(),
            companion_wait: config.companion_wait,
        }
    }
}

/// Work out everything needed to start the selected game, applying the user's
/// overrides where present and otherwise using Steam's own installation data.
pub fn resolve(config: &Config, paths: &AppPaths) -> Result<Resolved> {
    let detection = detect::detect();
    let steam = detection
        .steam
        .as_ref()
        .context("no Steam installation was found")?;

    let game = config.game;
    let install = match config.game_path(game) {
        Some(path) => {
            if !path.is_dir() {
                bail!(
                    "the configured game directory does not exist: {}",
                    path.display()
                );
            }
            let mut install = detect::inspect_game_dir(game, path);
            install.build_id = None;
            install
        }
        None => detection.game(game).cloned().with_context(|| {
            format!("{} was not found in any Steam library", game.display_name())
        })?,
    };

    if !install.windows_ready {
        bail!(
            "the Windows build of {} is missing. Enable Steam Play/Proton for the game in Steam once, then try again.",
            game.display_name()
        );
    }

    let proton = match &config.proton_path {
        Some(path) => detection
            .proton_by_path(path)
            .map(|index| detection.protons[index].clone())
            .or_else(|| detect::proton_from_directory(path)),
        None => None,
    }
    .or_else(|| {
        detection
            .default_proton_index()
            .map(|index| detection.protons[index].clone())
    })
    .context("no Proton installation was found. Install Proton 9.0 from Steam first.")?;

    // Use the root that owns the selected installation, not simply the first
    // detected root. This keeps a game in a Flatpak library inside the Flatpak
    // sandbox even when native Steam is also installed.
    let steam_root = steam.root_for_path(&install.path);
    let flatpak = detect::Steam::is_flatpak_root(&steam_root);

    let prefix = config
        .prefix_path
        .clone()
        .or_else(|| detection.steam_prefix_for(game, Some(&install.path)))
        .unwrap_or_else(|| {
            paths
                .data_dir
                .join("prefix")
                .join(game.app_id().to_string())
        });

    Ok(Resolved {
        install,
        proton,
        prefix,
        steam_root,
        flatpak,
    })
}
