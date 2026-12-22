use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{Game, Rendering};

/// The directory name used under `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`.
const APP_DIR: &str = "haulnix";
/// The directory name used before the project was renamed in 0.2.0. It is only
/// used to migrate an existing installation once.
const LEGACY_APP_DIR: &str = "truckersmp-linux";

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
        let data_root = data_root()?;

        let config_dir = config_root.join(APP_DIR);
        fs::create_dir_all(&config_dir)
            .with_context(|| format!("could not create {}", config_dir.display()))?;

        let config_file = config_dir.join("config.json");
        let data_override = std::env::var_os("HAULNIX_DATA_DIR").map(PathBuf::from);
        let legacy_data = data_root.join(LEGACY_APP_DIR);

        let data_dir = match &data_override {
            Some(path) => path.clone(),
            None => {
                let data_dir = data_root.join(APP_DIR);
                migrate_directory(&legacy_data, &data_dir);
                data_dir
            }
        };

        // The configuration may point at the old data directory (client
        // directory or Proton prefix overrides), so move those paths too.
        let rewrite = (data_override.is_none() && data_dir.is_dir())
            .then_some((legacy_data.as_path(), data_dir.as_path()));
        migrate_file(
            &config_root.join(LEGACY_APP_DIR).join("config.json"),
            &config_file,
            rewrite,
        );
        remove_legacy_helpers(&data_dir);

        let log_dir = data_dir.join("logs");
        let mod_dir = std::env::var_os("HAULNIX_MOD_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("TruckersMP"));

        fs::create_dir_all(&log_dir)
            .with_context(|| format!("could not create {}", log_dir.display()))?;

        Ok(Self {
            config_file,
            data_dir: data_dir.clone(),
            mod_dir,
            log_file: log_dir.join("launcher.log"),
            injector: data_dir.join("bin").join("haulnix-inject.exe"),
        })
    }
}

/// The host-visible data root. Flatpak redirects `XDG_DATA_HOME` into
/// `~/.var/app/<id>/data`, which a Proton process started on the host cannot
/// see, so a sandboxed launcher stores its files in the real home instead.
fn data_root() -> Result<PathBuf> {
    if crate::host::is_flatpak() {
        let home = dirs::home_dir().context("could not determine the home directory")?;
        return Ok(home.join(".local").join("share"));
    }
    dirs::data_dir().context("could not determine the user data directory")
}

/// Copy a configuration left behind by a pre-0.2.0 installation and rewrite
/// paths that pointed into the old data directory. Copying rather than moving
/// keeps the old version usable if the user goes back.
fn migrate_file(legacy: &Path, destination: &Path, rewrite: Option<(&Path, &Path)>) {
    if destination.exists() || !legacy.is_file() {
        return;
    }
    let Ok(text) = fs::read_to_string(legacy) else {
        return;
    };
    let text = match rewrite {
        Some((old, new)) => {
            let (old, new) = (old.to_string_lossy(), new.to_string_lossy());
            text.replace(old.as_ref(), new.as_ref())
        }
        None => text,
    };
    if crate::util::write_atomic(destination, text.as_bytes()).is_ok() {
        eprintln!("note: migrated the configuration from {}", legacy.display());
    }
}

/// Move a data directory written by a pre-0.2.0 installation. A rename is
/// cheap even for a multi-gigabyte client directory; a failure is reported
/// and leaves the old directory in place.
fn migrate_directory(legacy: &Path, destination: &Path) {
    if destination.exists() || !legacy.is_dir() {
        return;
    }
    match fs::rename(legacy, destination) {
        Ok(()) => eprintln!(
            "note: moved the data directory from {} to {}",
            legacy.display(),
            destination.display()
        ),
        Err(error) => eprintln!(
            "warning: could not move {} to {}: {error}; the old directory is left in place",
            legacy.display(),
            destination.display()
        ),
    }
}

/// Remove helper executables written under their pre-0.2.0 names.
fn remove_legacy_helpers(data_dir: &Path) {
    for name in ["truckersmp-inject.exe", "truckersmp-flatpak-helper.sh"] {
        let _ = fs::remove_file(data_dir.join("bin").join(name));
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
    /// Optional overrides for the game's own mod directory (the folder the
    /// game reads `.scs` packages from), separate from `mod_dir`, which holds
    /// the downloaded TruckersMP client.
    pub ets2_mod_dir: Option<PathBuf>,
    pub ats_mod_dir: Option<PathBuf>,
    pub rendering: Rendering,
    pub extra_args: String,
    pub enable_overlay: bool,
    pub gamemode: bool,
    pub mangohud: bool,
    pub companion_app: Option<PathBuf>,
    pub companion_wait: u32,
    /// Whether the first-run setup guide was completed or skipped. Existing
    /// configurations written before the guide existed default to `true` so
    /// upgrades do not reopen it; a brand-new configuration starts at `false`.
    #[serde(default = "onboarding_completed_for_existing_configs")]
    pub onboarding_completed: bool,
}

fn onboarding_completed_for_existing_configs() -> bool {
    true
}

/// Upper bound for the companion app start delay, in seconds.
pub const MAX_COMPANION_WAIT: u32 = 120;

fn clamp_companion_wait(seconds: u32) -> u32 {
    seconds.min(MAX_COMPANION_WAIT)
}

/// Parse the companion delay field from Settings. An empty field means no
/// delay; values above [`MAX_COMPANION_WAIT`] are clamped.
pub fn parse_companion_wait(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    text.parse::<u32>().ok().map(clamp_companion_wait)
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
            ets2_mod_dir: None,
            ats_mod_dir: None,
            rendering: Rendering::Dx11,
            extra_args: String::new(),
            enable_overlay: false,
            gamemode: false,
            mangohud: false,
            companion_app: None,
            companion_wait: 15,
            onboarding_completed: false,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(mut config) => {
                    config.companion_wait = clamp_companion_wait(config.companion_wait);
                    config
                }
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
        let text = serde_json::to_string_pretty(self)?;
        crate::util::write_atomic(path, text.as_bytes())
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

    /// A configured override for the game's own `mod` folder, if any.
    pub fn game_mods_dir(&self, game: Game) -> Option<&Path> {
        match game {
            Game::Ets2 => self.ets2_mod_dir.as_deref(),
            Game::Ats => self.ats_mod_dir.as_deref(),
        }
    }

    pub fn set_game_mods_dir(&mut self, game: Game, path: Option<PathBuf>) {
        match game {
            Game::Ets2 => self.ets2_mod_dir = path,
            Game::Ats => self.ats_mod_dir = path,
        }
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

#[cfg(test)]
mod tests {
    use super::{
        Config, migrate_directory, migrate_file, parse_companion_wait, remove_legacy_helpers,
    };
    use crate::model::{Game, Rendering};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_directory(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "haulnix-config-{name}-{}-{:?}",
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
            ets2_mod_dir: Some(root.join("ets2-mods")),
            ats_mod_dir: Some(root.join("ats-mods")),
            rendering: Rendering::Gl,
            extra_args: "-some-extra-args".to_string(),
            enable_overlay: true,
            gamemode: true,
            mangohud: true,
            companion_app: Some(root.join("companion")),
            companion_wait: 30,
            onboarding_completed: true,
        };

        config.save(&path).expect("save config");
        let loaded = Config::load(&path);

        assert_same_config(&loaded, &config);
        assert!(
            !root.join(".config.json.tmp").exists(),
            "temporary file was left behind"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn companion_delay_defaults_and_validates() {
        let existing: Config = serde_json::from_str(r#"{"game":"ats"}"#).expect("parse old config");
        assert_eq!(existing.companion_wait, 15);
        assert!(existing.companion_app.is_none());

        assert_eq!(parse_companion_wait(""), Some(0));
        assert_eq!(parse_companion_wait("  "), Some(0));
        assert_eq!(parse_companion_wait("0"), Some(0));
        assert_eq!(parse_companion_wait("30"), Some(30));
        assert_eq!(parse_companion_wait(" 45 "), Some(45));
        assert_eq!(parse_companion_wait("999"), Some(120));
        assert_eq!(parse_companion_wait("-1"), None);
        assert_eq!(parse_companion_wait("soon"), None);

        let root = test_directory("companion-delay");
        let path = root.join("config.json");
        fs::write(
            &path,
            r#"{"companion_app":"/opt/tool","companion_wait":999}"#,
        )
        .expect("write config");
        let loaded = Config::load(&path);
        assert_eq!(loaded.companion_app, Some(PathBuf::from("/opt/tool")));
        assert_eq!(loaded.companion_wait, 120);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn first_run_opens_the_setup_guide_but_upgrades_do_not() {
        assert!(!Config::default().onboarding_completed);

        let existing: Config = serde_json::from_str(r#"{"game":"ats"}"#).expect("parse old config");
        assert!(
            existing.onboarding_completed,
            "configurations written before the setup guide should not reopen it"
        );

        let opted_in: Config = serde_json::from_str(r#"{"onboarding_completed":false}"#)
            .expect("parse config with the setup guide disabled");
        assert!(!opted_in.onboarding_completed);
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

    #[test]
    fn migrates_a_legacy_configuration_file() {
        let root = test_directory("migrate-config");
        let legacy = root.join("truckersmp-linux").join("config.json");
        let destination = root.join("haulnix").join("config.json");
        fs::create_dir_all(legacy.parent().expect("legacy parent")).expect("create legacy dir");
        fs::create_dir_all(destination.parent().expect("destination parent"))
            .expect("create destination dir");
        fs::write(&legacy, "{\"game\":\"ats\"}").expect("write legacy config");

        migrate_file(&legacy, &destination, None);

        assert_eq!(
            fs::read_to_string(&destination).expect("read migrated config"),
            "{\"game\":\"ats\"}"
        );
        assert!(legacy.is_file(), "the legacy configuration is kept");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn migrates_a_legacy_data_directory() {
        let root = test_directory("migrate-data");
        let legacy = root.join("truckersmp-linux");
        let destination = root.join("haulnix");
        fs::create_dir_all(legacy.join("TruckersMP")).expect("create legacy data dir");
        fs::write(legacy.join("TruckersMP").join("core.dll"), "dll").expect("write legacy file");

        migrate_directory(&legacy, &destination);

        assert!(
            !legacy.exists(),
            "the legacy directory is moved, not copied"
        );
        assert_eq!(
            fs::read_to_string(destination.join("TruckersMP").join("core.dll"))
                .expect("read migrated file"),
            "dll"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_does_not_replace_existing_destinations() {
        let root = test_directory("migrate-existing");
        let legacy_file = root.join("legacy").join("config.json");
        let destination_file = root.join("config.json");
        fs::create_dir_all(legacy_file.parent().expect("legacy parent"))
            .expect("create legacy dir");
        fs::write(&legacy_file, "old").expect("write legacy config");
        fs::write(&destination_file, "current").expect("write current config");

        migrate_file(&legacy_file, &destination_file, None);
        assert_eq!(
            fs::read_to_string(&destination_file).expect("read current config"),
            "current"
        );

        let legacy_dir = root.join("legacy-data");
        let destination_dir = root.join("data");
        fs::create_dir_all(legacy_dir.join("old")).expect("create legacy data dir");
        fs::create_dir_all(destination_dir.join("current")).expect("create destination data dir");

        migrate_directory(&legacy_dir, &destination_dir);

        assert!(legacy_dir.is_dir(), "the legacy directory is kept");
        assert!(destination_dir.join("current").is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rewrites_legacy_data_paths_in_the_migrated_configuration() {
        let root = test_directory("migrate-paths");
        let legacy = root.join("legacy.json");
        let destination = root.join("config.json");
        let old = root.join("truckersmp-linux");
        let new = root.join("haulnix");
        fs::write(
            &legacy,
            format!("{{\"prefix_path\":\"{}/prefix\"}}", old.display()),
        )
        .expect("write legacy config");

        migrate_file(&legacy, &destination, Some((&old, &new)));

        assert_eq!(
            fs::read_to_string(&destination).expect("read migrated config"),
            format!("{{\"prefix_path\":\"{}/prefix\"}}", new.display())
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn removes_helper_executables_written_under_the_old_name() {
        let root = test_directory("legacy-helpers");
        let bin = root.join("bin");
        fs::create_dir_all(&bin).expect("create bin directory");
        fs::write(bin.join("truckersmp-inject.exe"), "old").expect("write old injector");
        fs::write(bin.join("truckersmp-flatpak-helper.sh"), "old").expect("write old helper");
        fs::write(bin.join("haulnix-inject.exe"), "new").expect("write new injector");

        remove_legacy_helpers(&root);

        assert!(!bin.join("truckersmp-inject.exe").exists());
        assert!(!bin.join("truckersmp-flatpak-helper.sh").exists());
        assert!(bin.join("haulnix-inject.exe").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
