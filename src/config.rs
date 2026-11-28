use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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
            Ok(text) => match serde_json::from_str(&text) {
                Ok(config) => config,
                Err(error) => {
                    warn_and_backup(
                        &format!("ignoring invalid configuration at {}", path.display()),
                        &format!("{error}"),
                        path,
                    );
                    Config::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(error) => {
                warn_and_backup(
                    &format!("could not read configuration at {}", path.display()),
                    &format!("{error}"),
                    path,
                );
                Config::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(parent) = parent {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)?;
        let temporary = path.with_extension("json.tmp");

        // Write and flush the new contents before replacing the old file so a
        // crash cannot leave a truncated or partially written configuration.
        let written = (|| -> Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&temporary)
                .with_context(|| format!("could not create {}", temporary.display()))?;
            file.write_all(text.as_bytes())
                .with_context(|| format!("could not write {}", temporary.display()))?;
            file.sync_all()
                .with_context(|| format!("could not flush {}", temporary.display()))?;
            Ok(())
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }

        fs::rename(&temporary, path)
            .with_context(|| format!("could not replace {}", path.display()))?;

        // Renaming is only durable once the directory entry itself is flushed.
        if let Some(parent) = parent {
            sync_directory(parent)
                .with_context(|| format!("could not flush the directory {}", parent.display()))?;
        }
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

/// Warns about an unusable configuration and preserves the file next to it.
fn warn_and_backup(message: &str, detail: &str, path: &Path) {
    match preserve_invalid(path) {
        Some(backup) => eprintln!(
            "warning: {message}: {detail}; preserved it at {}",
            backup.display()
        ),
        None => eprintln!("warning: {message}: {detail}"),
    }
}

/// Renames (or, failing that, copies) an unusable configuration to a
/// timestamped path so the user can recover it instead of losing it.
fn preserve_invalid(path: &Path) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let backup = unique_backup_path(path);
    if fs::rename(path, &backup).is_ok() {
        return Some(backup);
    }
    if fs::copy(path, &backup).is_ok() {
        let _ = fs::remove_file(path);
        return Some(backup);
    }
    None
}

/// Builds a backup path that does not replace an earlier backup made during
/// the same second.
fn unique_backup_path(path: &Path) -> PathBuf {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.json".to_string());
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let mut candidate = parent.join(format!("{name}.invalid-{seconds}"));
    let mut suffix = 1;
    while candidate.exists() {
        candidate = parent.join(format!("{name}.invalid-{seconds}-{suffix}"));
        suffix += 1;
    }
    candidate
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Config;
    use crate::model::{Game, Rendering};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_directory(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "truckersmp-config-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create test directory");
        root
    }

    fn backups(directory: &Path) -> Vec<PathBuf> {
        let mut paths: Vec<_> = fs::read_dir(directory)
            .expect("read test directory")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains(".invalid-"))
            })
            .collect();
        paths.sort();
        paths
    }

    fn assert_same_config(left: &Config, right: &Config) {
        assert_eq!(
            serde_json::to_value(left).expect("serialize left config"),
            serde_json::to_value(right).expect("serialize right config")
        );
    }

    #[test]
    fn save_and_load_round_trip() {
        let root = test_directory("round-trip");
        let path = root.join("config.json");
        let config = Config {
            game: Game::Ats,
            ets2_path: Some(root.join("ets2")),
            ats_path: Some(root.join("ats")),
            proton_path: Some(root.join("proton")),
            prefix_path: Some(root.join("prefix")),
            mod_dir: Some(root.join("mods")),
            rendering: Rendering::Gl,
            extra_args: "-some-extra-args".to_string(),
            enable_overlay: true,
        };

        config.save(&path).expect("save config");
        let loaded = Config::load(&path);

        assert_same_config(&loaded, &config);
        assert!(
            !root.join("config.json.tmp").exists(),
            "temporary file was left behind"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_configuration_is_backed_up_and_defaults_are_returned() {
        let root = test_directory("invalid");
        let path = root.join("config.json");
        fs::write(&path, "{ this is not json").expect("write invalid config");

        let loaded = Config::load(&path);

        assert_same_config(&loaded, &Config::default());
        assert!(
            !path.exists(),
            "invalid configuration should be moved aside"
        );
        let backups = backups(&root);
        assert_eq!(backups.len(), 1, "expected exactly one backup: {backups:?}");
        assert_eq!(
            fs::read_to_string(&backups[0]).expect("read backup"),
            "{ this is not json"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_configuration_does_not_replace_an_existing_backup() {
        let root = test_directory("existing-backup");
        let path = root.join("config.json");
        fs::write(&path, "broken").expect("write invalid config");
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before the unix epoch")
            .as_secs();
        let existing = root.join(format!("config.json.invalid-{seconds}"));
        fs::write(&existing, "previous backup").expect("write existing backup");

        let _ = Config::load(&path);

        assert_eq!(
            fs::read_to_string(&existing).expect("read existing backup"),
            "previous backup"
        );
        assert_eq!(
            backups(&root).len(),
            2,
            "the new backup should get its own name"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
