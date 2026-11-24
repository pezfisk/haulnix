use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::model::Game;

#[derive(Clone, Debug)]
pub struct Steam {
    /// The Steam installation used for `STEAM_COMPAT_CLIENT_INSTALL_PATH`.
    pub root: PathBuf,
    /// Every Steam root that was found (native, Flatpak, legacy paths).
    pub roots: Vec<PathBuf>,
    /// Every library folder, including the root library.
    pub libraries: Vec<PathBuf>,
    /// Whether this is the Flatpak build of Steam.
    pub flatpak: bool,
}

#[derive(Clone, Debug)]
pub struct GameInstall {
    pub path: PathBuf,
    pub windows_ready: bool,
    pub build_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Proton {
    pub name: String,
    pub directory: PathBuf,
    pub executable: PathBuf,
    pub version: String,
    pub major: Option<u32>,
    pub score: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Detection {
    pub steam: Option<Steam>,
    pub games: Vec<(Game, GameInstall)>,
    pub protons: Vec<Proton>,
    pub steam_running: bool,
}

impl Detection {
    pub fn game(&self, game: Game) -> Option<&GameInstall> {
        self.games
            .iter()
            .find(|(candidate, _)| *candidate == game)
            .map(|(_, install)| install)
    }

    pub fn default_proton_index(&self) -> Option<usize> {
        self.protons
            .iter()
            .enumerate()
            .max_by_key(|(_, proton)| proton.score)
            .map(|(index, _)| index)
    }

    pub fn proton_by_path(&self, path: &Path) -> Option<usize> {
        self.protons
            .iter()
            .position(|proton| proton.executable == path || proton.directory == path)
    }

    pub fn steam_prefix(&self, game: Game) -> Option<PathBuf> {
        let steam = self.steam.as_ref()?;
        for library in &steam.libraries {
            let compatdata = library
                .join("steamapps")
                .join("compatdata")
                .join(game.app_id().to_string());
            if compatdata.join("pfx").is_dir() {
                return Some(compatdata);
            }
        }
        None
    }
}

pub fn detect() -> Detection {
    let roots = steam_roots();
    let steam = roots.first().cloned().map(|root| {
        let libraries = steam_libraries(&roots);
        let flatpak = root
            .components()
            .any(|part| part.as_os_str() == "com.valvesoftware.Steam");
        Steam {
            root,
            roots: roots.clone(),
            libraries,
            flatpak,
        }
    });

    let mut games = Vec::new();
    let mut protons = Vec::new();
    if let Some(steam) = &steam {
        for game in Game::ALL {
            if let Some(install) = find_game(steam, game) {
                games.push((game, install));
            }
        }
        protons = find_protons(steam);
    }

    Detection {
        steam,
        games,
        protons,
        steam_running: steam_running(),
    }
}

fn steam_roots() -> Vec<PathBuf> {
    let home = dirs::home_dir();
    let mut candidates = Vec::new();

    if let Some(value) = std::env::var_os("STEAM_ROOT") {
        candidates.push(PathBuf::from(value));
    }
    if let Some(home) = &home {
        candidates.extend([
            home.join(".steam/steam"),
            home.join(".local/share/Steam"),
            home.join(".steam/root"),
            home.join(".steam/debian-installation"),
            home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            home.join("snap/steam/common/.local/share/Steam"),
            home.join("snap/steam/common/.steam/steam"),
        ]);
    }
    candidates.push(PathBuf::from("/usr/share/steam"));

    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for candidate in candidates {
        if !candidate.join("steamapps").is_dir() {
            continue;
        }
        let canonical = fs::canonicalize(&candidate).unwrap_or(candidate);
        if seen.insert(canonical.clone()) {
            result.push(canonical);
        }
    }

    // Put the conventional native installation first so that
    // STEAM_COMPAT_CLIENT_INSTALL_PATH points at the one Steam actually uses.
    result.sort_by_key(|path| {
        let conventional = path.ends_with("Steam") && !path.to_string_lossy().contains(".var/app");
        if conventional {
            0
        } else {
            1
        }
    });
    result
}

fn steam_libraries(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut libraries = Vec::new();

    let mut add = |path: PathBuf| {
        let canonical = fs::canonicalize(&path).unwrap_or(path);
        if canonical.join("steamapps").is_dir() && seen.insert(canonical.clone()) {
            libraries.push(canonical);
        }
    };

    for root in roots {
        add(root.clone());

        for relative in [
            "steamapps/libraryfolders.vdf",
            "SteamApps/libraryfolders.vdf",
        ] {
            let file = root.join(relative);
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            for line in text.lines() {
                if let Some(path) = vdf_path_value(line) {
                    let path = PathBuf::from(path);
                    let path = if path.is_absolute() {
                        path
                    } else {
                        root.join(path)
                    };
                    add(path);
                }
            }
        }
    }

    libraries
}

fn vdf_path_value(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if !trimmed.to_ascii_lowercase().starts_with("\"path\"") {
        return None;
    }
    let rest = trimmed["\"path\"".len()..].trim_start();
    let start = rest.find('"')? + 1;
    let end = rest[start..].find('"')? + start;
    Some(unescape_vdf(&rest[start..end]))
}

fn unescape_vdf(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => result.push('\\'),
                Some('"') => result.push('"'),
                Some(other) => {
                    result.push('\\');
                    result.push(other);
                }
                None => result.push('\\'),
            }
        } else {
            result.push(ch);
        }
    }
    result
}

fn find_game(steam: &Steam, game: Game) -> Option<GameInstall> {
    let mut fallback: Option<GameInstall> = None;

    for library in &steam.libraries {
        let steamapps = library.join("steamapps");
        let directory = steamapps.join("common").join(game.steam_dir_name());
        if !directory.is_dir() {
            continue;
        }

        let mut install = inspect_game_dir(game, &directory);
        install.build_id = read_build_id(&steamapps, game);

        if install.windows_ready {
            return Some(install);
        }
        if fallback.is_none() {
            fallback = Some(install);
        }
    }

    fallback
}

/// Inspect a directory supplied by the user or discovered from Steam.
pub fn inspect_game_dir(game: Game, directory: &Path) -> GameInstall {
    let windows_exe = directory.join("bin").join("win_x64").join(game.exe_name());
    GameInstall {
        path: directory.to_path_buf(),
        windows_ready: windows_exe.is_file(),
        build_id: None,
    }
}

fn read_build_id(steamapps: &Path, game: Game) -> Option<String> {
    let file = steamapps.join(format!("appmanifest_{}.acf", game.app_id()));
    let text = fs::read_to_string(file).ok()?;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("\"buildid\"") {
            let rest = rest.trim_start();
            let start = rest.find('"')? + 1;
            let end = rest[start..].find('"')? + start;
            return Some(rest[start..end].to_string());
        }
    }
    None
}

fn find_protons(steam: &Steam) -> Vec<Proton> {
    let mut directories = Vec::new();
    let mut seen = HashSet::new();

    for root in &steam.roots {
        directories.push(root.join("steamapps").join("common"));
        directories.push(root.join("compatibilitytools.d"));
    }
    for library in &steam.libraries {
        directories.push(library.join("steamapps").join("common"));
    }
    if let Some(home) = dirs::home_dir() {
        directories.push(home.join(".local/share/Steam/compatibilitytools.d"));
        directories.push(home.join(".steam/steam/compatibilitytools.d"));
    }

    let mut protons = Vec::new();
    for directory in directories {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(executable) = proton_executable(&path) else {
                continue;
            };
            let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(canonical.clone()) {
                continue;
            }

            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| canonical.to_string_lossy().to_string());
            let version = read_proton_version(&path).unwrap_or_else(|| name.clone());
            let (major, minor) = parse_version(&version)
                .or_else(|| parse_version(&name))
                .unwrap_or((None, None));

            let mut proton = Proton {
                name,
                directory: canonical,
                executable,
                version,
                major,
                score: 0,
            };
            proton.score = proton_score(&proton, minor);
            protons.push(proton);
        }
    }

    protons.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    protons
}

/// Build a Proton entry for a directory chosen manually in the settings.
pub fn proton_from_directory(directory: &Path) -> Option<Proton> {
    let executable = if directory.is_file() {
        directory.to_path_buf()
    } else {
        proton_executable(directory)?
    };
    let directory = if directory.is_file() {
        directory.parent().unwrap_or(directory).to_path_buf()
    } else {
        directory.to_path_buf()
    };
    let canonical = fs::canonicalize(&directory).unwrap_or(directory);
    let name = canonical
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| canonical.to_string_lossy().to_string());
    let version = read_proton_version(&canonical).unwrap_or_else(|| name.clone());
    let (major, minor) = parse_version(&version)
        .or_else(|| parse_version(&name))
        .unwrap_or((None, None));
    let mut proton = Proton {
        name,
        directory: canonical,
        executable,
        version,
        major,
        score: 0,
    };
    proton.score = proton_score(&proton, minor);
    Some(proton)
}

fn proton_executable(directory: &Path) -> Option<PathBuf> {
    [
        directory.join("proton"),
        directory.join("files").join("bin").join("proton"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

fn read_proton_version(directory: &Path) -> Option<String> {
    for candidate in [directory.join("version"), directory.join("files/version")] {
        if let Ok(text) = fs::read_to_string(candidate) {
            let text = clean_version(text.trim());
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// Steam's compatibilitytools.d version files look like
/// `1731271619 GE-Proton9-19-3-gec2fa8a9`; drop the build timestamp.
fn clean_version(text: &str) -> String {
    if let Some((first, rest)) = text.split_once(' ') {
        if !rest.trim().is_empty() && first.chars().all(|ch| ch.is_ascii_digit()) {
            return rest.trim().to_string();
        }
    }
    text.to_string()
}

/// Pick the first small version number in a Proton name/version string.
fn parse_version(value: &str) -> Option<(Option<u32>, Option<u32>)> {
    let mut numbers = Vec::new();
    let mut current = String::new();
    for ch in value.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else if !current.is_empty() {
            if current.len() <= 2 {
                if let Ok(number) = current.parse::<u32>() {
                    if (4..=20).contains(&number) {
                        numbers.push(number);
                    }
                }
            }
            current.clear();
        }
        if numbers.len() == 2 {
            break;
        }
    }
    match numbers.as_slice() {
        [major, minor] => Some((Some(*major), Some(*minor))),
        [major] => Some((Some(*major), None)),
        _ => None,
    }
}

fn proton_score(proton: &Proton, minor: Option<u32>) -> i32 {
    let major = proton.major.unwrap_or(0);
    // TruckersMP is known to work best with Proton 9/8. Proton 11 currently
    // has Steam IPC problems when Proton is started outside of Steam.
    let base = match major {
        9 => 1000,
        8 => 900,
        10 => 800,
        7 => 700,
        6 => 600,
        5 => 500,
        11 => 200,
        _ => 100,
    };
    let minor = minor.unwrap_or(0).min(99) as i32;
    let bonus = if proton.name.starts_with("GE-Proton") {
        30
    } else if proton.name.starts_with("Proton ") || proton.name.starts_with("Proton-") {
        20
    } else {
        0
    };
    base + minor + bonus
}

pub fn steam_running() -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let Ok(comm) = fs::read_to_string(entry.path().join("comm")) else {
            continue;
        };
        if comm.trim() == "steam" {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proton_versions() {
        assert_eq!(parse_version("GE-Proton9-20"), Some((Some(9), Some(20))));
        assert_eq!(parse_version("Proton 8.0"), Some((Some(8), None)));
        assert_eq!(
            parse_version("1731271619 GE-Proton9-19-3"),
            Some((Some(9), Some(19)))
        );
        assert_eq!(parse_version("Proton - Experimental"), None);
    }

    #[test]
    fn cleans_timestamped_versions() {
        assert_eq!(
            clean_version("1731271619 GE-Proton9-19-3-gec2fa8a9"),
            "GE-Proton9-19-3-gec2fa8a9"
        );
        assert_eq!(clean_version("9.0-4"), "9.0-4");
    }

    #[test]
    fn parses_library_folder_paths() {
        assert_eq!(
            vdf_path_value("\t\t\t\t\t\"path\"\t\t\"/home/me/Games/Steam\""),
            Some("/home/me/Games/Steam".to_string())
        );
        assert_eq!(vdf_path_value("\"time\" \"123\""), None);
    }
}
