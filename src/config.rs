use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::model::{Game, Rendering};

/// A small XDG-aware set of paths used by the launcher.
#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub mod_dir: PathBuf,
    pub log_file: PathBuf,
    pub injector: PathBuf,
}

impl AppPaths {
    pub fn new() -> Result<Self> {
        let config_root =
            dirs::config_dir().context("could not determine the user configuration directory")?;
        let data_root = dirs::data_dir().context("could not determine the user data directory")?;

        let config_dir = config_root.join("truckersmp-linux");
        let data_dir = std::env::var_os("TRUCKERSMP_LINUX_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_root.join("truckersmp-linux"));

        let log_dir = data_dir.join("logs");
        let mod_dir = std::env::var_os("TRUCKERSMP_LINUX_MOD_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("TruckersMP"));

        fs::create_dir_all(&config_dir)
            .with_context(|| format!("could not create {}", config_dir.display()))?;
        fs::create_dir_all(&log_dir)
            .with_context(|| format!("could not create {}", log_dir.display()))?;

        Ok(Self {
            config_file: config_dir.join("config.json"),
            data_dir: data_dir.clone(),
            mod_dir,
            log_file: log_dir.join("launcher.log"),
            injector: data_dir.join("bin").join("truckersmp-inject.exe"),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub game: Game,
    pub ets2_path: Option<PathBuf>,
    pub ats_path: Option<PathBuf>,
    pub proton_path: Option<PathBuf>,
    pub prefix_path: Option<PathBuf>,
    pub mod_dir: Option<PathBuf>,
    pub rendering: Rendering,
    pub extra_args: String,
    pub enable_overlay: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            game: Game::Ets2,
            ets2_path: None,
            ats_path: None,
            proton_path: None,
            prefix_path: None,
            mod_dir: None,
            rendering: Rendering::Dx11,
            extra_args: String::new(),
            enable_overlay: false,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                eprintln!(
                    "warning: ignoring invalid configuration at {}: {error}",
                    path.display()
                );
                Config::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(error) => {
                eprintln!(
                    "warning: could not read configuration at {}: {error}",
                    path.display()
                );
                Config::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, text)
            .with_context(|| format!("could not write {}", temporary.display()))?;
        fs::rename(&temporary, path)
            .with_context(|| format!("could not replace {}", path.display()))?;
        Ok(())
    }

    pub fn game_path(&self, game: Game) -> Option<&Path> {
        match game {
            Game::Ets2 => self.ets2_path.as_deref(),
            Game::Ats => self.ats_path.as_deref(),
        }
    }

    pub fn set_game_path(&mut self, game: Game, path: Option<PathBuf>) {
        match game {
            Game::Ets2 => self.ets2_path = path,
            Game::Ats => self.ats_path = path,
        }
    }

    pub fn mod_dir(&self, paths: &AppPaths) -> PathBuf {
        self.mod_dir
            .clone()
            .unwrap_or_else(|| paths.mod_dir.clone())
    }
}
