//! Game mod-directory and game-version discovery.
//!
//! Under Proton the game runs with its own `Documents` directory inside the
//! prefix. On this launcher's target setups that is
//! `<compatdata>/<appid>/pfx/drive_c/users/steamuser/Documents/<game>`, and it
//! is usually a real directory rather than a link to the host `Documents`.
//! We therefore prefer the prefix path and only fall back to the host or the
//! game installation when no Proton prefix exists.

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::launch;
use crate::model::Game;

/// Where the effective mod directory came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModDirSource {
    /// The user set an explicit override in Settings.
    Override,
    /// The Proton prefix's `Documents` folder.
    Prefix,
    /// The host user's `Documents` folder.
    HostDocuments,
    /// A `mod` folder inside the game installation.
    GameDirectory,
}

/// The resolved game mod directory and related information.
#[derive(Clone, Debug)]
pub struct Location {
    /// The folder the game reads `.scs` packages from.
    pub mod_dir: PathBuf,
    pub source: ModDirSource,
    /// Whether the Proton prefix already exists. Installing into a prefix
    /// Proton has not created yet would race with `wineboot`, so callers
    /// should ask the user to run the game once first.
    pub prefix_present: bool,
    /// The version from `game.log.txt`, when the game has run.
    pub game_version: Option<String>,
}

impl Location {
    /// Whether the folder can be used without the user creating a prefix
    /// through Steam first.
    pub fn available(&self) -> bool {
        match self.source {
            ModDirSource::Override => true,
            ModDirSource::Prefix => self.prefix_present,
            // The `mod` folder is created on install, but its parent must
            // already exist (the host user-data folder or the game directory).
            ModDirSource::HostDocuments | ModDirSource::GameDirectory => {
                self.mod_dir.parent().is_some_and(|parent| parent.is_dir())
            }
        }
    }
}

/// The Windows user folder (`.../drive_c/users/<user>`) inside a Proton prefix.
pub fn prefix_user_dir(prefix: &Path) -> PathBuf {
    windows_user_root(&launch::prefix_parent(prefix).join("pfx"))
}

/// The game's `Documents/<game>` folder inside a Proton prefix.
pub fn game_documents_dir(prefix: &Path, game: Game) -> PathBuf {
    windows_user_dir(&launch::prefix_parent(prefix).join("pfx"), game)
}

/// Resolve the game mod directory for `game`.
///
/// `prefix` is the directory that contains `pfx` (the launcher's
/// `Resolved::prefix`); `game_dir` is the game installation, if known.
pub fn resolve(config: &Config, game: Game, prefix: &Path, game_dir: Option<&Path>) -> Location {
    let prefix_root = launch::prefix_parent(prefix);
    let prefix_present = prefix_root.join("pfx").join("drive_c").is_dir();

    let prefix_user = windows_user_dir(&prefix_root.join("pfx"), game);
    let host_documents =
        dirs::document_dir().or_else(|| dirs::home_dir().map(|home| home.join("Documents")));
    let host_user = host_documents.map(|documents| documents.join(game.steam_dir_name()));
    let game_mod = game_dir.map(|directory| directory.join("mod"));

    let (selected, source) = choose(
        config.game_mods_dir(game),
        prefix_present,
        &prefix_user,
        host_user.as_deref(),
        game_mod.as_deref(),
    );
    let mod_dir = if source == ModDirSource::Override {
        selected.clone()
    } else {
        selected.join("mod")
    };

    let mut version_dirs: Vec<&Path> = vec![selected.as_path()];
    for candidate in [host_user.as_deref(), Some(prefix_user.as_path())]
        .into_iter()
        .flatten()
    {
        if !version_dirs.contains(&candidate) {
            version_dirs.push(candidate);
        }
    }
    let game_version = version_dirs.into_iter().find_map(read_game_version);

    Location {
        mod_dir,
        source,
        prefix_present,
        game_version,
    }
}

/// Pick the game user-data directory and record why it won.
fn choose(
    override_dir: Option<&Path>,
    prefix_present: bool,
    prefix_user: &Path,
    host_user: Option<&Path>,
    game_mod: Option<&Path>,
) -> (PathBuf, ModDirSource) {
    if let Some(directory) = override_dir {
        return (directory.to_path_buf(), ModDirSource::Override);
    }

    if prefix_present {
        // The Proton prefix is authoritative even when the game has not
        // created its `Documents/<game>` folder yet: that is where the game
        // will read it. A known host folder is not the same folder.
        return (prefix_user.to_path_buf(), ModDirSource::Prefix);
    }

    if let Some(directory) = host_user.filter(|directory| directory.is_dir()) {
        return (directory.to_path_buf(), ModDirSource::HostDocuments);
    }
    if let Some(directory) = game_mod
        .and_then(Path::parent)
        .filter(|directory| directory.is_dir())
    {
        return (directory.to_path_buf(), ModDirSource::GameDirectory);
    }
    (prefix_user.to_path_buf(), ModDirSource::Prefix)
}

fn windows_user_dir(pfx: &Path, game: Game) -> PathBuf {
    windows_user_root(pfx)
        .join("Documents")
        .join(game.steam_dir_name())
}

/// Find the Windows user folder Proton uses.
///
/// Proton normally uses `steamuser`, but a copied prefix can carry another
/// name. `Public` and `defaultuser0` are deliberately skipped.
fn windows_user_root(pfx: &Path) -> PathBuf {
    let users = pfx.join("drive_c").join("users");
    let preferred = users.join("steamuser");
    if preferred.is_dir() {
        return preferred;
    }

    let Ok(entries) = fs::read_dir(&users) else {
        return preferred;
    };
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            !name.eq_ignore_ascii_case("Public") && !name.eq_ignore_ascii_case("defaultuser0")
        })
        .filter(|path| path.join("Documents").is_dir())
        .collect();
    candidates.sort();
    candidates.into_iter().next().unwrap_or(preferred)
}

/// Read the game version from the `game.log.txt` the game writes next to its
/// profiles. The version is on the `init ver.` line, not the first line.
fn read_game_version(user_dir: &Path) -> Option<String> {
    let path = user_dir.join("game.log.txt");
    let metadata = fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }

    // The line appears early; cap the read so a huge or tampered log cannot
    // stall the UI.
    let file = fs::File::open(path).ok()?.take(512 * 1024);
    for line in BufReader::new(file)
        .lines()
        .map_while(|line| line.ok())
        .take(4000)
    {
        if let Some(version) = parse_version_line(&line) {
            return Some(version);
        }
    }
    None
}

/// Extract `1.62.3.3s` from a line such as
/// `00:00:00:15.205 : Euro Truck Simulator 2 init ver.1.62.3.3s (rev. ...)`.
fn parse_version_line(line: &str) -> Option<String> {
    let marker = " init ver.";
    let start = line.find(marker)? + marker.len();
    let rest = &line[start..];
    let mut version = String::new();
    for character in rest.chars() {
        if character.is_ascii_digit() || character == '.' {
            version.push(character);
        } else if character == 's' && !version.is_empty() && !version.ends_with('s') {
            version.push(character);
            break;
        } else {
            break;
        }
    }
    if version.chars().any(|character| character.is_ascii_digit()) {
        Some(version.trim_end_matches('.').to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Location, ModDirSource, choose, parse_version_line, read_game_version, windows_user_dir,
    };
    use crate::config::Config;
    use crate::model::Game;
    use crate::mods::test_support::TempDir;
    use std::fs;
    use std::path::{Path, PathBuf};

    #[test]
    fn override_always_wins() {
        let (directory, source) = choose(
            Some(Path::new("/custom/mods")),
            true,
            Path::new("/prefix/ets2"),
            Some(Path::new("/home/me/Documents/ets2")),
            Some(Path::new("/game")),
        );
        assert_eq!(directory, PathBuf::from("/custom/mods"));
        assert_eq!(source, ModDirSource::Override);
    }

    #[test]
    fn an_existing_prefix_wins_over_host_documents() {
        let (directory, source) = choose(
            None,
            true,
            Path::new("/prefix/Documents/ets2"),
            Some(Path::new("/home/me/Documents/ets2")),
            None,
        );
        assert_eq!(directory, PathBuf::from("/prefix/Documents/ets2"));
        assert_eq!(source, ModDirSource::Prefix);
    }

    #[test]
    fn without_a_prefix_an_existing_host_folder_wins() {
        let temp = TempDir::new("host");
        let (directory, source) = choose(
            None,
            false,
            Path::new("/prefix/ets2"),
            Some(temp.path()),
            None,
        );
        assert_eq!(directory, temp.path());
        assert_eq!(source, ModDirSource::HostDocuments);
    }

    #[test]
    fn the_override_is_the_final_mod_folder() {
        let temp = TempDir::new("override");
        let override_dir = temp.path().join("custom-mods");
        let mut config = Config::default();
        config.set_game_mods_dir(Game::Ets2, Some(override_dir.clone()));

        let location = super::resolve(&config, Game::Ets2, &temp.path().join("prefix"), None);
        assert_eq!(location.mod_dir, override_dir);
        assert_eq!(location.source, ModDirSource::Override);
    }

    #[test]
    fn availability_checks_the_parent_not_the_mod_folder() {
        let temp = TempDir::new("available");
        let user_dir = temp.path().join("Euro Truck Simulator 2");
        fs::create_dir_all(&user_dir).unwrap();

        let available = Location {
            mod_dir: user_dir.join("mod"),
            source: ModDirSource::HostDocuments,
            prefix_present: false,
            game_version: None,
        };
        assert!(available.available());

        let missing = Location {
            mod_dir: temp.path().join("missing").join("mod"),
            source: ModDirSource::HostDocuments,
            prefix_present: false,
            game_version: None,
        };
        assert!(!missing.available());

        let prefix = Location {
            mod_dir: temp.path().join("prefix").join("mod"),
            source: ModDirSource::Prefix,
            prefix_present: true,
            game_version: None,
        };
        assert!(prefix.available());
    }

    #[test]
    fn finds_the_preferred_and_fallback_windows_users() {
        let temp = TempDir::new("users");
        let pfx = temp.path().join("pfx");
        let steamuser = pfx
            .join("drive_c")
            .join("users")
            .join("steamuser")
            .join("Documents");
        fs::create_dir_all(&steamuser).unwrap();
        assert_eq!(
            windows_user_dir(&pfx, Game::Ets2),
            steamuser.join("Euro Truck Simulator 2")
        );

        let other = pfx
            .join("drive_c")
            .join("users")
            .join("someone")
            .join("Documents");
        fs::create_dir_all(&other).unwrap();
        let pfx_without_preferred = temp.path().join("other-prefix");
        let other = pfx_without_preferred
            .join("drive_c")
            .join("users")
            .join("someone")
            .join("Documents");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(
            windows_user_dir(&pfx_without_preferred, Game::Ats),
            other.join("American Truck Simulator")
        );
    }

    #[test]
    fn resolves_prefix_user_and_document_folders() {
        let temp = TempDir::new("prefix-docs");
        let prefix = temp.path().join("compatdata").join("227300");
        let user = prefix
            .join("pfx")
            .join("drive_c")
            .join("users")
            .join("steamuser");
        fs::create_dir_all(user.join("Documents")).unwrap();

        assert_eq!(super::prefix_user_dir(&prefix), user);
        assert_eq!(
            super::prefix_user_dir(&prefix.join("pfx")),
            user,
            "a path pointing at pfx is normalized"
        );
        assert_eq!(
            super::game_documents_dir(&prefix, Game::Ets2),
            user.join("Documents").join("Euro Truck Simulator 2")
        );
    }

    #[test]
    fn parses_the_init_version_line() {
        assert_eq!(
            parse_version_line(
                "00:00:00:15.205 : Euro Truck Simulator 2 init ver.1.62.3.3s (rev. 7173c707daa0)"
            ),
            Some("1.62.3.3s".to_string())
        );
        assert_eq!(
            parse_version_line("American Truck Simulator init ver.1.54.2.18 (rev. abc)"),
            Some("1.54.2.18".to_string())
        );
        assert_eq!(
            parse_version_line("************ : log created on : Monday"),
            None
        );
    }

    #[test]
    fn reads_the_version_from_the_game_log() {
        let temp = TempDir::new("log");
        fs::write(
            temp.path().join("game.log.txt"),
            "************ : log created on : Monday\n00:00:00:15.205 : Euro Truck Simulator 2 init ver.1.62.3.3s (rev. 7173)\n",
        )
        .unwrap();
        assert_eq!(
            read_game_version(temp.path()),
            Some("1.62.3.3s".to_string())
        );
        assert_eq!(read_game_version(&temp.path().join("missing")), None);
    }
}
