use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::model::Game;

#[derive(Clone, Debug)]
pub struct Steam {
    /// The default Steam installation. This is `STEAM_ROOT` when it is set,
    /// otherwise the first detected root.
    pub root: PathBuf,
    /// Every Steam root that was found (native, Flatpak, legacy paths).
    pub roots: Vec<PathBuf>,
    /// Every library folder, including the root library, with the root that
    /// owns it.
    pub libraries: Vec<SteamLibrary>,
    /// An explicit `STEAM_ROOT`, which takes priority over detected roots.
    pub explicit_root: Option<PathBuf>,
}

/// A Steam library and the Steam root that declared it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteamLibrary {
    pub path: PathBuf,
    pub root: PathBuf,
}

impl Steam {
    /// Whether a Steam root is the Flatpak build of Steam.
    pub fn is_flatpak_root(root: &Path) -> bool {
        root.components()
            .any(|part| part.as_os_str() == "com.valvesoftware.Steam")
    }

    /// The Steam root that should be used for a game installed at `path`.
    ///
    /// An explicit `STEAM_ROOT` always wins, so users can force the Steam
    /// installation used for `STEAM_COMPAT_CLIENT_INSTALL_PATH`. Otherwise the
    /// library with the longest matching path decides, which keeps a game in a
    /// secondary (possibly Flatpak) library with its owning root.
    pub fn root_for_path(&self, path: &Path) -> PathBuf {
        if let Some(root) = &self.explicit_root {
            return root.clone();
        }

        let path = normalize_path(path);
        let mut best: Option<(&SteamLibrary, usize)> = None;
        for library in &self.libraries {
            let library_path = normalize_path(&library.path);
            if path.starts_with(&library_path) {
                let depth = library_path.components().count();
                if best.is_none_or(|(_, best_depth)| depth > best_depth) {
                    best = Some((library, depth));
                }
            }
        }
        best.map(|(library, _)| library.root.clone())
            .unwrap_or_else(|| self.root.clone())
    }

    /// Find the Proton prefix for a game, preferring the library that owns the
    /// selected installation.
    pub fn prefix_for_path(&self, game: Game, install: Option<&Path>) -> Option<PathBuf> {
        let preferred_root = install.map(|path| self.root_for_path(path));
        let mut libraries: Vec<&SteamLibrary> = self.libraries.iter().collect();
        if let Some(root) = &preferred_root {
            libraries.sort_by_key(|library| u8::from(&library.root != root));
        }

        for library in libraries {
            let compatdata = library
                .path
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

fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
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

    /// Find the Proton prefix for a game, taking a configured install path into
    /// account.
    pub fn steam_prefix_for(&self, game: Game, install: Option<&Path>) -> Option<PathBuf> {
        self.steam.as_ref()?.prefix_for_path(game, install)
    }
}

pub fn detect() -> Detection {
    let (roots, explicit_root) = steam_roots();
    let steam = if roots.is_empty() {
        None
    } else {
        let libraries = steam_libraries(&roots);
        let root = explicit_root.clone().unwrap_or_else(|| roots[0].clone());
        Some(Steam {
            root,
            roots: roots.clone(),
            libraries,
            explicit_root,
        })
    };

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

fn steam_roots() -> (Vec<PathBuf>, Option<PathBuf>) {
    let home = dirs::home_dir();
    let mut candidates = Vec::new();

    let explicit_root = std::env::var_os("STEAM_ROOT")
        .map(PathBuf::from)
        .filter(|path| path.join("steamapps").is_dir())
        .map(|path| fs::canonicalize(&path).unwrap_or(path));

    if let Some(explicit_root) = &explicit_root {
        candidates.push(explicit_root.clone());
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

    // Keep an explicit STEAM_ROOT first and put the conventional native
    // installation before other detected roots so that
    // STEAM_COMPAT_CLIENT_INSTALL_PATH points at the one Steam actually uses.
    let explicit = explicit_root.as_ref();
    result.sort_by_key(|path| {
        if explicit == Some(path) {
            0
        } else if path.ends_with("Steam") && !path.to_string_lossy().contains(".var/app") {
            1
        } else {
            2
        }
    });
    (result, explicit_root)
}

fn steam_libraries(roots: &[PathBuf]) -> Vec<SteamLibrary> {
    let mut seen = HashSet::new();
    let mut libraries = Vec::new();

    for root in roots {
        add_library(&mut libraries, &mut seen, root.clone(), root);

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
                    add_library(&mut libraries, &mut seen, path, root);
                }
            }
        }
    }

    libraries
}

fn add_library(
    libraries: &mut Vec<SteamLibrary>,
    seen: &mut HashSet<PathBuf>,
    path: PathBuf,
    root: &Path,
) {
    let canonical = fs::canonicalize(&path).unwrap_or(path);
    if canonical.join("steamapps").is_dir() && seen.insert(canonical.clone()) {
        libraries.push(SteamLibrary {
            path: canonical,
            root: root.to_path_buf(),
        });
    }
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
        let steamapps = library.path.join("steamapps");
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
        directories.push(library.path.join("steamapps").join("common"));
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

/// Build a Proton entry for a path chosen manually in the settings. The path
/// may be the Proton root, a directory inside it, or the `proton` executable.
pub fn proton_from_directory(path: &Path) -> Option<Proton> {
    let (directory, executable) = proton_root(path)?;
    let name = directory
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| directory.to_string_lossy().to_string());
    let version = read_proton_version(&directory).unwrap_or_else(|| name.clone());
    let (major, minor) = parse_version(&version)
        .or_else(|| parse_version(&name))
        .unwrap_or((None, None));
    let mut proton = Proton {
        name,
        directory,
        executable,
        version,
        major,
        score: 0,
    };
    proton.score = proton_score(&proton, minor);
    Some(proton)
}

/// Walk up from `path` to the real Proton root. This matters when the user
/// picked `.../files/bin/proton`: `Proton.directory` must be the directory that
/// contains `files/`, not `.../files/bin`.
fn proton_root(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let is_file = canonical.is_file();
    let start = if is_file {
        if canonical.file_name().map(|name| name == "proton") != Some(true) {
            return None;
        }
        canonical.parent()?.to_path_buf()
    } else if canonical.is_dir() {
        canonical.clone()
    } else {
        return None;
    };

    for candidate in start.ancestors() {
        let Some(executable) = proton_root_executable(candidate) else {
            continue;
        };
        if !is_file || canonical.starts_with(candidate) {
            return Some((candidate.to_path_buf(), executable));
        }
    }
    None
}

/// A Proton root has either `files/` or the old `dist/` layout. Requiring one
/// of them keeps `.../files/bin` from being mistaken for the root.
fn proton_root_executable(directory: &Path) -> Option<PathBuf> {
    if !(directory.join("files").is_dir() || directory.join("dist").is_dir()) {
        return None;
    }
    proton_executable(directory)
}

fn proton_executable(directory: &Path) -> Option<PathBuf> {
    [
        directory.join("proton"),
        directory.join("files").join("bin").join("proton"),
        directory.join("dist").join("bin").join("proton"),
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
    if let Some((first, rest)) = text.split_once(' ')
        && !rest.trim().is_empty()
        && first.chars().all(|ch| ch.is_ascii_digit())
    {
        return rest.trim().to_string();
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
            if current.len() <= 2
                && let Ok(number) = current.parse::<u32>()
                && (4..=20).contains(&number)
            {
                numbers.push(number);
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

/// Find the Steam account that was used most recently. Steam sets
/// `SteamAppUser` for games it starts; setting it ourselves keeps native and
/// Flatpak launches consistent.
pub fn active_steam_user(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("config").join("loginusers.vdf")).ok()?;
    let users = parse_login_users(&text);
    users
        .iter()
        .find(|user| user.most_recent)
        .or_else(|| users.iter().max_by_key(|user| user.timestamp))
        .and_then(|user| user.account_name.clone())
}

#[derive(Debug, Default)]
struct LoginUser {
    account_name: Option<String>,
    most_recent: bool,
    timestamp: u64,
}

fn parse_login_users(text: &str) -> Vec<LoginUser> {
    let mut users = Vec::new();
    let mut current: Option<LoginUser> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "{" {
            continue;
        }
        if trimmed == "}" {
            if let Some(user) = current.take()
                && user.account_name.is_some()
            {
                users.push(user);
            }
            continue;
        }

        let tokens = vdf_tokens(trimmed);
        match tokens.as_slice() {
            [key] => {
                if key.len() >= 15 && key.chars().all(|ch| ch.is_ascii_digit()) {
                    if let Some(user) = current.take()
                        && user.account_name.is_some()
                    {
                        users.push(user);
                    }
                    current = Some(LoginUser::default());
                }
            }
            [key, value, ..] => {
                let Some(user) = current.as_mut() else {
                    continue;
                };
                match key.as_str() {
                    "AccountName" => user.account_name = Some(value.clone()),
                    "MostRecent" => user.most_recent = value == "1",
                    "Timestamp" => user.timestamp = value.parse().unwrap_or(0),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if let Some(user) = current
        && user.account_name.is_some()
    {
        users.push(user);
    }
    users
}

fn vdf_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch != '"' {
            continue;
        }
        let mut token = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => break,
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        token.push(escaped);
                    }
                }
                other => token.push(other),
            }
        }
        tokens.push(token);
    }
    tokens
}

pub fn steam_running() -> bool {
    if crate::host::is_flatpak() {
        return host_steam_running();
    }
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

/// The sandbox only sees its own processes, so ask the host to scan `/proc`.
fn host_steam_running() -> bool {
    const SCRIPT: &str = r#"
for comm in /proc/[0-9]*/comm; do
    [ -r "$comm" ] || continue
    IFS= read -r name < "$comm" 2>/dev/null || true
    if [ "$name" = "steam" ]; then
        exit 0
    fi
done
exit 1
"#;
    let mut probe = Command::new("sh");
    probe.arg("-c").arg(SCRIPT);
    let mut command = crate::host::wrap(probe);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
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

    #[test]
    fn associates_libraries_with_their_roots() {
        let steam = Steam {
            root: PathBuf::from("/native/Steam"),
            roots: vec![
                PathBuf::from("/native/Steam"),
                PathBuf::from("/home/me/.var/app/com.valvesoftware.Steam/data/Steam"),
            ],
            libraries: vec![
                SteamLibrary {
                    path: PathBuf::from("/native/Steam"),
                    root: PathBuf::from("/native/Steam"),
                },
                SteamLibrary {
                    path: PathBuf::from("/flatpak/lib"),
                    root: PathBuf::from("/home/me/.var/app/com.valvesoftware.Steam/data/Steam"),
                },
            ],
            explicit_root: None,
        };

        assert_eq!(
            steam.root_for_path(Path::new("/flatpak/lib/steamapps/common/Game")),
            PathBuf::from("/home/me/.var/app/com.valvesoftware.Steam/data/Steam")
        );
        assert_eq!(
            steam.root_for_path(Path::new("/native/Steam/steamapps/common/Game")),
            PathBuf::from("/native/Steam")
        );
    }

    #[test]
    fn explicit_steam_root_wins() {
        let steam = Steam {
            root: PathBuf::from("/explicit"),
            roots: vec![PathBuf::from("/explicit")],
            libraries: vec![SteamLibrary {
                path: PathBuf::from("/flatpak/lib"),
                root: PathBuf::from("/flatpak"),
            }],
            explicit_root: Some(PathBuf::from("/explicit")),
        };
        assert_eq!(
            steam.root_for_path(Path::new("/flatpak/lib/steamapps/common/Game")),
            PathBuf::from("/explicit")
        );
    }

    #[test]
    fn detects_flatpak_roots() {
        assert!(Steam::is_flatpak_root(Path::new(
            "/home/me/.var/app/com.valvesoftware.Steam/data/Steam"
        )));
        assert!(!Steam::is_flatpak_root(Path::new(
            "/home/me/.local/share/Steam"
        )));
    }

    #[test]
    fn finds_the_login_user() {
        let text = r#"
"users"
{
	"76561198000000001"
	{
		"AccountName"		"old"
		"MostRecent"		"0"
		"Timestamp"		"100"
	}
	"76561198000000002"
	{
		"AccountName"		"current"
		"MostRecent"		"1"
		"Timestamp"		"200"
	}
}
"#;
        let users = parse_login_users(text);
        assert_eq!(users.len(), 2);
        assert_eq!(users[1].account_name.as_deref(), Some("current"));
        assert!(users[1].most_recent);
    }

    #[test]
    fn finds_the_proton_root_behind_an_executable() {
        let root = std::env::temp_dir().join(format!(
            "haulnix-proton-root-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("files").join("bin")).unwrap();
        fs::write(root.join("proton"), "#!/bin/sh\n").unwrap();
        fs::write(root.join("files").join("bin").join("proton"), "#!/bin/sh\n").unwrap();

        let proton = proton_from_directory(&root.join("files").join("bin").join("proton"))
            .expect("the executable should resolve to a Proton root");
        assert_eq!(proton.directory, fs::canonicalize(&root).unwrap());
        assert_eq!(proton.executable, root.join("proton"));

        let _ = fs::remove_dir_all(&root);
    }
}
