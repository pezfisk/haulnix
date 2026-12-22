use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::config::MAX_COMPANION_WAIT;
use crate::detect::{self, Proton};
use crate::model::{Game, Rendering};
use crate::tmp;

const INJECTOR_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/haulnix-inject.exe"));

#[derive(Clone, Debug)]
pub struct LaunchOptions {
    pub proton: Proton,
    pub game: Game,
    pub game_dir: PathBuf,
    pub mod_dir: PathBuf,
    pub prefix: PathBuf,
    pub steam_root: PathBuf,
    pub flatpak: bool,
    pub rendering: Rendering,
    pub extra_args: String,
    pub enable_overlay: bool,
    pub gamemode: bool,
    pub mangohud: bool,
    pub companion_app: Option<PathBuf>,
    pub companion_wait: u32,
}

/// The environment applied to the final Proton process. Diagnostics and the
/// native/Flatpak launch paths all use this builder so they cannot drift.
#[derive(Clone, Debug)]
pub struct LaunchEnvironment {
    variables: Vec<(String, String)>,
    removed: Vec<&'static str>,
}

impl LaunchEnvironment {
    pub fn variables(&self) -> &[(String, String)] {
        &self.variables
    }

    pub fn removed(&self) -> &[&'static str] {
        &self.removed
    }

    /// Apply the environment to a native Proton command. Removals run first so
    /// a value such as `LD_PRELOAD` can be replaced deliberately.
    pub fn apply(&self, command: &mut Command) {
        for name in &self.removed {
            command.env_remove(name);
        }
        for (name, value) in &self.variables {
            command.env(name, value);
        }
    }
}

/// Variables that must not leak from the launcher's own runtime into Proton.
const REMOVED_ENVIRONMENT: [&str; 4] =
    ["LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONHOME", "PYTHONPATH"];

/// Build the environment for the game process. These variables mimic what
/// Steam sets for games it launches, which Steamworks and Proton rely on, but
/// they must not be applied to the Steam client or the Flatpak helper.
pub fn launch_environment(options: &LaunchOptions) -> LaunchEnvironment {
    let app_id = options.game.app_id().to_string();
    let prefix = prefix_parent(&options.prefix);
    let mut variables = vec![
        (
            "STEAM_COMPAT_CLIENT_INSTALL_PATH".to_string(),
            options.steam_root.to_string_lossy().to_string(),
        ),
        (
            "STEAM_COMPAT_DATA_PATH".to_string(),
            prefix.to_string_lossy().to_string(),
        ),
        ("SteamAppId".to_string(), app_id.clone()),
        ("SteamGameId".to_string(), app_id.clone()),
        ("SteamAppID".to_string(), app_id.clone()),
        ("SteamOverlayGameId".to_string(), app_id),
        ("SteamClientLaunch".to_string(), "1".to_string()),
        ("SteamEnv".to_string(), "1".to_string()),
        ("PROTON_USE_WINED3D".to_string(), "0".to_string()),
        ("WINEDLLOVERRIDES".to_string(), winedll_overrides()),
        // Fatal injector errors must not open a modal message box when the
        // launcher runs without an interactive desktop.
        ("HAULNIX_INJECTOR_QUIET".to_string(), "1".to_string()),
    ];

    if let Some(user) = detect::active_steam_user(&options.steam_root) {
        variables.push(("SteamAppUser".to_string(), user));
    }

    if options.enable_overlay {
        let overlay = options
            .steam_root
            .join("ubuntu12_64")
            .join("gameoverlayrenderer.so");
        if overlay.is_file() {
            variables.push((
                "LD_PRELOAD".to_string(),
                overlay.to_string_lossy().to_string(),
            ));
        }
    }

    LaunchEnvironment {
        variables,
        removed: REMOVED_ENVIRONMENT.to_vec(),
    }
}

/// Normalize a prefix path: Proton expects the directory that *contains* `pfx`.
pub fn prefix_parent(path: &Path) -> PathBuf {
    if path.file_name().map(|name| name == "pfx").unwrap_or(false) {
        path.parent().unwrap_or(path).to_path_buf()
    } else {
        path.to_path_buf()
    }
}

/// Install Microsoft's native 64-bit `d3dcompiler_47.dll` into the Proton
/// prefix. TruckersMP's overlay compiles D3D11 shaders, and Proton's vkd3d
/// shader compiler currently crashes on them.
pub fn ensure_native_d3dcompiler(options: &LaunchOptions, cache_dir: &Path) -> Result<()> {
    let prefix = prefix_parent(&options.prefix);
    let system32 = prefix
        .join("pfx")
        .join("drive_c")
        .join("windows")
        .join("system32");
    let target = system32.join("d3dcompiler_47.dll");

    if let Ok(hash) = tmp::hash_file(&target)
        && hash.eq_ignore_ascii_case(tmp::D3DCOMPILER_MD5)
    {
        return Ok(());
    }

    let source = tmp::fetch_d3dcompiler(cache_dir)?;
    if !system32.is_dir() {
        initialize_prefix(options)?;
    }
    if !system32.is_dir() {
        bail!(
            "the Proton prefix does not contain {}; run the game once through Steam first",
            system32.display()
        );
    }

    let temporary = target.with_extension("dll.tmp");
    fs::copy(&source, &temporary).with_context(|| {
        format!(
            "could not copy the shader compiler to {}",
            temporary.display()
        )
    })?;
    fs::rename(&temporary, &target)
        .with_context(|| format!("could not install {}", target.display()))?;

    let hash = tmp::hash_file(&target)?;
    if !hash.eq_ignore_ascii_case(tmp::D3DCOMPILER_MD5) {
        bail!("the installed shader compiler has an unexpected checksum");
    }
    Ok(())
}

/// Run Proton through NixOS's `steam-run` FHS when the host provides it.
///
/// Steam's NixOS package keeps Proton inside an FHS environment because a bare
/// NixOS host has no `/usr/lib/libfreetype.so.6`; Wine then cannot load
/// FreeType and the game fails to start. Other distributions run Proton
/// directly, and inside Flatpak Steam the Steam sandbox provides the libraries.
fn proton_command(proton: &Path, steam_run: Option<&Path>) -> Command {
    match steam_run {
        Some(steam_run) => {
            let mut command = Command::new(steam_run);
            command.arg(proton);
            command
        }
        None => Command::new(proton),
    }
}

const GAMEMODE_PROGRAM: &str = "gamemoderun";
const MANGOHUD_PROGRAM: &str = "mangohud";

pub fn gamemode_available() -> bool {
    crate::host::find_host_program(GAMEMODE_PROGRAM).is_some()
}

pub fn mangohud_available() -> bool {
    crate::host::find_host_program(MANGOHUD_PROGRAM).is_some()
}

fn required_tool(
    enabled: bool,
    program: &str,
    package: &str,
    setting: &str,
) -> Result<Option<PathBuf>> {
    if !enabled {
        return Ok(None);
    }
    crate::host::find_host_program(program)
        .map(Some)
        .with_context(|| {
            format!(
                "{program} was not found. Install the {package} package or turn off {setting} in Settings."
            )
        })
}

fn launch_tools(options: &LaunchOptions) -> Result<(Option<PathBuf>, Option<PathBuf>)> {
    Ok((
        required_tool(options.gamemode, GAMEMODE_PROGRAM, "gamemode", "GameMode")?,
        required_tool(options.mangohud, MANGOHUD_PROGRAM, "mangohud", "MangoHud")?,
    ))
}

/// Wrap a host command with GameMode and/or MangoHud, matching the usual
/// `gamemoderun mangohud %command%` order from Steam launch options.
fn wrap_launch_tools(
    command: Command,
    gamemode: Option<&Path>,
    mangohud: Option<&Path>,
) -> Command {
    let tools: Vec<&Path> = [gamemode, mangohud].into_iter().flatten().collect();
    let Some((first, rest)) = tools.split_first() else {
        return command;
    };

    let program = command.get_program().to_os_string();
    let mut wrapped = Command::new(first);
    wrapped.args(rest);
    wrapped.arg(program);
    wrapped.args(command.get_args());
    wrapped
}

/// Start the optional companion program before the game. The process is
/// detached, then this waits for the configured delay so it can connect.
pub fn start_companion(options: &LaunchOptions, on_wait: impl FnOnce(u32)) -> Result<()> {
    let Some(program) = &options.companion_app else {
        return Ok(());
    };
    if !program.is_file() {
        bail!("the companion app was not found: {}", program.display());
    }
    let mut command = Command::new(program);
    if let Some(parent) = program
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        command.current_dir(parent);
    }
    // Set stdio on the wrapped command: flatpak-spawn builds a new Command
    // and does not carry these handles over.
    let mut command = crate::host::wrap(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .with_context(|| format!("could not start the companion app {}", program.display()))?;
    // Reap the detached process when it exits so a long-lived launcher does
    // not accumulate zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });

    let wait = options.companion_wait.min(MAX_COMPANION_WAIT);
    if wait > 0 {
        on_wait(wait);
        std::thread::sleep(std::time::Duration::from_secs(u64::from(wait)));
    }
    Ok(())
}

fn initialize_prefix(options: &LaunchOptions) -> Result<()> {
    let prefix = prefix_parent(&options.prefix);
    fs::create_dir_all(&prefix)
        .with_context(|| format!("could not create {}", prefix.display()))?;
    let steam_run = crate::host::find_host_program("steam-run");
    let mut proton = proton_command(&options.proton.executable, steam_run.as_deref());
    proton
        .args(["run", "wineboot"])
        .current_dir(&options.game_dir);
    launch_environment(options).apply(&mut proton);
    // Do not load the game overlay into wineboot.
    proton.env_remove("LD_PRELOAD");
    let mut command = crate::host::wrap(proton);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = command
        .status()
        .context("could not run wineboot to initialize the Proton prefix")?;
    if !status.success() {
        bail!("wineboot failed while initializing the Proton prefix");
    }
    Ok(())
}

fn install_embedded(destination: &Path, bytes: &[u8]) -> Result<PathBuf> {
    if fs::read(destination).ok().as_deref() != Some(bytes) {
        crate::util::write_atomic(destination, bytes)
            .with_context(|| format!("could not install {}", destination.display()))?;
    }
    Ok(destination.to_path_buf())
}

pub fn prepare_injector(destination: &Path) -> Result<PathBuf> {
    install_embedded(destination, INJECTOR_BYTES)
}

/// Check that a file is a native PE32+ image for x86-64. This catches text
/// files, truncated downloads and random files placed in the client directory
/// before Proton starts the game.
pub fn is_pe64(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut dos_header = [0u8; 64];
    if file.read_exact(&mut dos_header).is_err() {
        return false;
    }
    if dos_header[0] != b'M' || dos_header[1] != b'Z' {
        return false;
    }
    let pe_offset = u32::from_le_bytes([
        dos_header[0x3c],
        dos_header[0x3d],
        dos_header[0x3e],
        dos_header[0x3f],
    ]) as u64;
    if !(64..=16 * 1024 * 1024).contains(&pe_offset) {
        return false;
    }
    if file.seek(SeekFrom::Start(pe_offset)).is_err() {
        return false;
    }
    let mut nt_header = [0u8; 6];
    if file.read_exact(&mut nt_header).is_err() {
        return false;
    }
    &nt_header[0..4] == b"PE\0\0" && u16::from_le_bytes([nt_header[4], nt_header[5]]) == 0x8664
}

const FLATPAK_APP_ID: &str = "com.valvesoftware.Steam";
const FLATPAK_HELPER: &str = include_str!("flatpak_helper.sh");

/// Install the POSIX shell helper that starts Steam inside the Flatpak sandbox
/// and waits for login before running Proton. The helper is run with
/// `flatpak run --command=sh`, so it does not need Python or an executable bit.
pub fn prepare_flatpak_helper(destination: &Path) -> Result<PathBuf> {
    install_embedded(destination, FLATPAK_HELPER.as_bytes())
}

pub fn flatpak_helper_path(injector: &Path) -> PathBuf {
    injector
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("haulnix-flatpak-helper.sh")
}

/// Translate an absolute Unix path into the Windows form Wine exposes for it
/// (`Z:\...`). Wine happens to translate absolute Unix arguments received from
/// the command line, but relying on that is fragile; the injector is a Windows
/// executable, so give it explicit Windows paths. Non-absolute paths are left
/// alone because they are already relative to Wine's current directory.
fn wine_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text.starts_with('/') {
        format!("Z:{}", text.replace('/', "\\"))
    } else {
        text.into_owned()
    }
}

#[derive(Clone, Copy)]
enum LaunchTarget<'a> {
    Multiplayer(&'a Path),
    Singleplayer,
}

impl LaunchTarget<'_> {
    fn is_multiplayer(self) -> bool {
        matches!(self, Self::Multiplayer(_))
    }
}

fn game_executable(options: &LaunchOptions) -> PathBuf {
    options
        .game_dir
        .join("bin")
        .join("win_x64")
        .join(options.game.exe_name())
}

fn proton_arguments(options: &LaunchOptions, target: LaunchTarget<'_>) -> Result<Vec<String>> {
    let mut arguments = match target {
        LaunchTarget::Multiplayer(injector) => vec![
            "run".to_string(),
            injector.to_string_lossy().to_string(),
            wine_path(&options.game_dir),
            wine_path(&options.mod_dir),
        ],
        LaunchTarget::Singleplayer => vec![
            "run".to_string(),
            game_executable(options).to_string_lossy().to_string(),
        ],
    };
    arguments.extend([
        "-rdevice".to_string(),
        options.rendering.arg().to_string(),
        "-nointro".to_string(),
        "-64bit".to_string(),
        // DirectStorage's Windows implementation is a common crash source
        // under Proton. The game falls back to its normal loader.
        "-nodstorage".to_string(),
    ]);
    let extra = shell_words::split(options.extra_args.trim())
        .context("the extra game arguments are not quoted correctly")?;
    arguments.extend(extra);
    Ok(arguments)
}

fn winedll_overrides() -> String {
    let mut overrides = std::env::var("WINEDLLOVERRIDES").unwrap_or_default();
    if !overrides
        .split(';')
        .any(|part| part.trim_start().starts_with("d3dcompiler_47"))
    {
        if !overrides.is_empty() && !overrides.ends_with(';') {
            overrides.push(';');
        }
        overrides.push_str("d3dcompiler_47=n,b");
    }
    overrides
}

/// Build the `flatpak run` command that executes Proton inside the Flatpak
/// sandbox. Steam's IPC is only visible inside that sandbox, so starting
/// Steam and the game in the same sandbox is required for SteamAPI_Init().
///
/// Game-only environment is passed to the helper as arguments instead of
/// `flatpak --env`, so Steam and the shell helper do not inherit `SteamAppId`,
/// `WINEDLLOVERRIDES` or `LD_PRELOAD`.
fn flatpak_arguments(
    options: &LaunchOptions,
    target: LaunchTarget<'_>,
    helper: &Path,
) -> Result<Vec<String>> {
    let prefix = prefix_parent(&options.prefix);
    let mut arguments = vec![
        "run".to_string(),
        "--command=sh".to_string(),
        format!("--cwd={}", options.game_dir.display()),
    ];

    let mut exposed = HashSet::new();
    let mut expose = |path: &Path, arguments: &mut Vec<String>| {
        if exposed.insert(path.to_path_buf()) {
            arguments.push(format!("--filesystem={}", path.display()));
        }
    };
    expose(&options.game_dir, &mut arguments);
    expose(&options.proton.directory, &mut arguments);
    expose(&prefix, &mut arguments);
    if target.is_multiplayer() {
        expose(&options.mod_dir, &mut arguments);
    }
    // The helper reads config/loginusers.vdf and Proton needs the overlay
    // library from the Steam root.
    expose(&options.steam_root, &mut arguments);
    if let Some(parent) = helper.parent() {
        expose(parent, &mut arguments);
    }

    arguments.push(FLATPAK_APP_ID.to_string());
    arguments.push(helper.to_string_lossy().to_string());

    // Tell the helper where Steam lives instead of relying on the Flatpak app
    // having home access; the same root is also exposed with --filesystem
    // above and passed to Proton through STEAM_COMPAT_CLIENT_INSTALL_PATH.
    arguments.push("--haulnix-steam-root".to_string());
    arguments.push(options.steam_root.to_string_lossy().to_string());

    let environment = launch_environment(options);
    for (key, value) in environment.variables() {
        arguments.push("--haulnix-env".to_string());
        arguments.push(format!("{key}={value}"));
    }
    for name in environment.removed() {
        arguments.push("--haulnix-unset".to_string());
        arguments.push((*name).to_string());
    }

    arguments.push("--".to_string());
    arguments.push(options.proton.executable.to_string_lossy().to_string());
    arguments.extend(proton_arguments(options, target)?);
    Ok(arguments)
}

fn flatpak_command(
    options: &LaunchOptions,
    target: LaunchTarget<'_>,
    helper: &Path,
) -> Result<Command> {
    let mut command = Command::new("flatpak");
    command
        .args(flatpak_arguments(options, target, helper)?)
        .current_dir(&options.game_dir);
    Ok(command)
}

fn build_flatpak_command(
    options: &LaunchOptions,
    target: LaunchTarget<'_>,
    helper: &Path,
) -> Result<Command> {
    let helper = prepare_flatpak_helper(helper)?;
    flatpak_command(options, target, &helper)
}

/// Stop the running Flatpak Steam client. The launcher starts it again inside
/// the sandbox where the game will run.
pub fn stop_flatpak_steam() {
    let mut kill = Command::new("flatpak");
    kill.args(["kill", FLATPAK_APP_ID]);
    if !crate::host::wrap(kill)
        .status()
        .is_ok_and(|status| status.success())
    {
        return;
    }
    for _ in 0..50 {
        if !flatpak_app_running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Whether Steam's Flatpak is still running. `flatpak ps` is checked instead
/// of the process list so a native Steam does not keep the launcher waiting.
fn flatpak_app_running() -> bool {
    let mut command = Command::new("flatpak");
    command.args(["ps", "--columns=application"]);
    let Ok(output) = crate::host::wrap(command).output() else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.trim() == FLATPAK_APP_ID)
}

fn validate_launch(options: &LaunchOptions, target: LaunchTarget<'_>) -> Result<()> {
    if !options.proton.executable.is_file() {
        bail!(
            "the selected Proton executable does not exist: {}",
            options.proton.executable.display()
        );
    }

    let game_exe = game_executable(options);
    if !game_exe.is_file() {
        bail!(
            "{} was not found. Enable Steam Play (Proton) for the game in Steam once so the Windows build is downloaded.",
            game_exe.display()
        );
    }

    if target.is_multiplayer() {
        let core = options.mod_dir.join(options.game.core_dll());
        if !core.is_file() {
            bail!(
                "the TruckersMP core DLL is missing ({}). Install or update the client first.",
                core.display()
            );
        }
        if !is_pe64(&core) {
            bail!(
                "the TruckersMP core DLL is not a valid 64-bit Windows DLL ({}). \
                 Install or update the client again, and do not place unrelated files in the client directory.",
                core.display()
            );
        }
    }

    let prefix = prefix_parent(&options.prefix);
    fs::create_dir_all(&prefix)
        .with_context(|| format!("could not create the Proton prefix at {}", prefix.display()))?;
    Ok(())
}

pub fn build_command(options: &LaunchOptions, injector: &Path) -> Result<Command> {
    let target = LaunchTarget::Multiplayer(injector);
    validate_launch(options, target)?;
    launch_command(options, target, &flatpak_helper_path(injector))
}

/// Build the command for a normal single-player launch through Proton without
/// loading the TruckersMP client or injector.
pub fn build_singleplayer_command(options: &LaunchOptions, helper: &Path) -> Result<Command> {
    let target = LaunchTarget::Singleplayer;
    validate_launch(options, target)?;
    launch_command(options, target, helper)
}

/// The command that starts the game without the file checks `build_command`
/// performs, so `--dry-run` can print a command even when files are missing.
fn launch_command(
    options: &LaunchOptions,
    target: LaunchTarget<'_>,
    helper: &Path,
) -> Result<Command> {
    let command = if options.flatpak {
        build_flatpak_command(options, target, helper)?
    } else {
        native_command(options, target)?
    };
    Ok(crate::host::wrap(command))
}

fn native_command(options: &LaunchOptions, target: LaunchTarget<'_>) -> Result<Command> {
    let steam_run = crate::host::find_host_program("steam-run");
    let proton = proton_command(&options.proton.executable, steam_run.as_deref());
    let (gamemode, mangohud) = launch_tools(options)?;
    let mut command = wrap_launch_tools(proton, gamemode.as_deref(), mangohud.as_deref());
    command
        .args(&proton_arguments(options, target)?)
        .current_dir(&options.game_dir);
    launch_environment(options).apply(&mut command);
    Ok(command)
}

pub fn spawn(command: &mut Command) -> Result<Child> {
    command
        .spawn()
        .context("could not start Proton. Check the selected Proton installation.")
}

pub fn describe(options: &LaunchOptions, injector: &Path) -> Result<String> {
    // A dry run must not install the Flatpak helper as a side effect.
    let target = LaunchTarget::Multiplayer(injector);
    let command = if options.flatpak {
        flatpak_command(options, target, &flatpak_helper_path(injector))?
    } else {
        native_command(options, target)?
    };
    let command = crate::host::wrap(command);
    let mut parts = vec![command.get_program().to_string_lossy().into_owned()];
    parts.extend(
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned()),
    );
    Ok(shell_words::join(parts))
}

/// Stop all Wine processes in the prefix. This is more reliable than killing
/// the `proton` process, because the game itself runs in a detached wineserver.
pub fn kill_wine(options: &LaunchOptions) -> bool {
    let prefix = prefix_parent(&options.prefix);
    for candidate in [
        options.proton.directory.join("dist/bin/wineserver"),
        options.proton.directory.join("files/bin/wineserver"),
    ] {
        if !candidate.is_file() {
            continue;
        }
        let mut command = Command::new(candidate);
        command
            .arg("-k")
            .env("WINEPREFIX", prefix.join("pfx"))
            .env("STEAM_COMPAT_DATA_PATH", &prefix);
        let status = crate::host::wrap(command).status();
        if matches!(status, Ok(status) if status.success()) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        FLATPAK_HELPER, LaunchOptions, LaunchTarget, flatpak_arguments, is_pe64,
        launch_environment, prefix_parent, proton_arguments, proton_command, start_companion,
        validate_launch, wine_path, wrap_launch_tools,
    };
    use crate::detect::Proton;
    use crate::model::{Game, Rendering};
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn test_options() -> LaunchOptions {
        LaunchOptions {
            proton: Proton {
                name: "Proton 9.0".to_string(),
                directory: PathBuf::from("/tmp/proton"),
                executable: PathBuf::from("/tmp/proton/proton"),
                version: "9.0".to_string(),
                major: Some(9),
                score: 1000,
            },
            game: Game::Ets2,
            game_dir: PathBuf::from("/tmp/game"),
            mod_dir: PathBuf::from("/tmp/mod"),
            prefix: PathBuf::from("/tmp/prefix/pfx"),
            steam_root: PathBuf::from("/tmp/steam-root"),
            flatpak: false,
            rendering: Rendering::Dx11,
            extra_args: String::new(),
            enable_overlay: false,
            gamemode: false,
            mangohud: false,
            companion_app: None,
            companion_wait: 15,
        }
    }

    #[test]
    fn launch_environment_uses_the_effective_prefix() {
        let environment = launch_environment(&test_options());
        let values: HashMap<_, _> = environment
            .variables()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();

        assert_eq!(values["STEAM_COMPAT_DATA_PATH"], "/tmp/prefix");
        assert_eq!(
            values["STEAM_COMPAT_CLIENT_INSTALL_PATH"],
            "/tmp/steam-root"
        );
        assert_eq!(values["SteamAppId"], "227300");
        assert_eq!(values["SteamGameId"], "227300");
        assert_eq!(values["SteamClientLaunch"], "1");
        assert_eq!(values["HAULNIX_INJECTOR_QUIET"], "1");
        assert!(values["WINEDLLOVERRIDES"].contains("d3dcompiler_47=n,b"));
        assert!(environment.removed().contains(&"LD_PRELOAD"));
    }

    #[test]
    fn launch_environment_adds_login_and_overlay_values() {
        let root = std::env::temp_dir().join(format!(
            "haulnix-launch-env-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::create_dir_all(root.join("ubuntu12_64")).unwrap();
        std::fs::write(
            root.join("config").join("loginusers.vdf"),
            "\"users\"\n{\n\t\"76561198000000002\"\n\t{\n\t\t\"AccountName\"\t\t\"trucker\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t}\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("ubuntu12_64").join("gameoverlayrenderer.so"), b"").unwrap();

        let mut options = test_options();
        options.steam_root = root.clone();
        options.enable_overlay = true;
        let environment = launch_environment(&options);
        let values: HashMap<_, _> = environment
            .variables()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();

        assert_eq!(values["SteamAppUser"], "trucker");
        assert_eq!(
            values["LD_PRELOAD"],
            root.join("ubuntu12_64")
                .join("gameoverlayrenderer.so")
                .to_string_lossy()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn flatpak_passes_game_environment_to_the_helper() {
        let injector = Path::new("/tmp/inject/haulnix-inject.exe");
        let arguments = flatpak_arguments(
            &test_options(),
            LaunchTarget::Multiplayer(injector),
            Path::new("/tmp/inject/haulnix-flatpak-helper.sh"),
        )
        .unwrap();

        assert!(arguments.iter().any(|argument| argument == "--command=sh"));
        assert!(
            arguments
                .iter()
                .any(|argument| argument == "--filesystem=/tmp/steam-root")
        );
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair[0] == "--haulnix-steam-root" && pair[1] == "/tmp/steam-root")
        );
        assert!(
            !arguments
                .iter()
                .any(|argument| argument.starts_with("--env="))
        );
        assert!(
            arguments
                .windows(2)
                .any(|pair| { pair[0] == "--haulnix-env" && pair[1] == "SteamAppId=227300" })
        );
        assert!(
            arguments.windows(2).any(|pair| {
                pair[0] == "--haulnix-env" && pair[1] == "HAULNIX_INJECTOR_QUIET=1"
            })
        );
        assert!(
            arguments
                .iter()
                .any(|argument| argument == "--haulnix-unset")
        );
        assert!(arguments.iter().any(|argument| argument == "--"));
    }

    #[test]
    fn singleplayer_launches_the_game_without_the_injector() {
        let arguments = proton_arguments(&test_options(), LaunchTarget::Singleplayer).unwrap();
        assert_eq!(arguments[0], "run");
        assert!(arguments[1].ends_with("bin/win_x64/eurotrucks2.exe"));
        assert!(!arguments.iter().any(|argument| argument.contains("inject")));
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair[0] == "-rdevice" && pair[1] == "dx11")
        );

        let flatpak = flatpak_arguments(
            &test_options(),
            LaunchTarget::Singleplayer,
            Path::new("/tmp/inject/haulnix-flatpak-helper.sh"),
        )
        .unwrap();
        assert!(
            !flatpak
                .iter()
                .any(|argument| argument == "--filesystem=/tmp/mod")
        );
        assert!(
            flatpak
                .iter()
                .any(|argument| argument == "--filesystem=/tmp/inject")
        );
    }

    #[test]
    fn singleplayer_validation_does_not_require_the_client_core_dll() {
        let root = std::env::temp_dir().join(format!(
            "haulnix-singleplayer-validation-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let proton = root.join("proton/proton");
        let game_dir = root.join("game");
        let game_exe = game_dir.join("bin/win_x64/eurotrucks2.exe");
        std::fs::create_dir_all(proton.parent().unwrap()).unwrap();
        std::fs::create_dir_all(game_exe.parent().unwrap()).unwrap();
        std::fs::write(&proton, b"").unwrap();
        std::fs::write(&game_exe, b"").unwrap();

        let mut options = test_options();
        options.proton.executable = proton;
        options.proton.directory = root.join("proton");
        options.game_dir = game_dir;
        options.mod_dir = root.join("mod");
        options.prefix = root.join("prefix/pfx");

        validate_launch(&options, LaunchTarget::Singleplayer)
            .expect("single-player must not require the client core DLL");
        let error = validate_launch(&options, LaunchTarget::Multiplayer(Path::new("injector")))
            .expect_err("multiplayer still requires the client core DLL");
        assert!(format!("{error:#}").contains("core DLL is missing"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn flatpak_helper_is_posix_shell() {
        assert!(!FLATPAK_HELPER.to_ascii_lowercase().contains("python"));

        let path =
            std::env::temp_dir().join(format!("haulnix-flatpak-helper-{}.sh", std::process::id()));
        std::fs::write(&path, FLATPAK_HELPER).unwrap();
        if let Ok(status) = Command::new("sh").arg("-n").arg(&path).status() {
            assert!(
                status.success(),
                "the embedded Flatpak helper is not valid sh"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wine_paths_are_explicit_windows_paths() {
        assert_eq!(
            wine_path(Path::new("/home/trucker/My Games/Euro Truck Simulator 2")),
            "Z:\\home\\trucker\\My Games\\Euro Truck Simulator 2"
        );
        assert_eq!(wine_path(Path::new("/tmp/game")), "Z:\\tmp\\game");
        assert_eq!(wine_path(Path::new("relative/path")), "relative/path");
    }

    #[test]
    fn strips_pfx_from_a_prefix_path() {
        assert_eq!(
            prefix_parent(Path::new("/tmp/compatdata/227300/pfx")),
            Path::new("/tmp/compatdata/227300")
        );
        assert_eq!(
            prefix_parent(Path::new("/tmp/compatdata/227300")),
            Path::new("/tmp/compatdata/227300")
        );
    }

    #[test]
    fn rejects_non_pe_files() {
        let path = std::env::temp_dir().join(format!("haulnix-pe-test-{}", std::process::id()));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"not a windows executable\n").unwrap();
        drop(file);
        assert!(!is_pe64(&path));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn runs_proton_through_steam_run_when_available() {
        let proton = Path::new("/tmp/proton/proton");
        let direct = proton_command(proton, None);
        assert_eq!(direct.get_program(), proton);

        let wrapped = proton_command(proton, Some(Path::new("/nix/store/steam-run")));
        assert_eq!(wrapped.get_program(), "/nix/store/steam-run");
        let arguments: Vec<_> = wrapped.get_args().collect();
        assert_eq!(arguments, [proton.as_os_str()]);
    }

    #[test]
    fn wraps_launch_commands_with_gamemode_and_mangohud() {
        let base = || {
            let mut command = Command::new("/tmp/proton");
            command.arg("run");
            command
        };

        let both = wrap_launch_tools(
            base(),
            Some(Path::new("/usr/bin/gamemoderun")),
            Some(Path::new("/usr/bin/mangohud")),
        );
        assert_eq!(both.get_program(), "/usr/bin/gamemoderun");
        let arguments: Vec<_> = both.get_args().collect();
        assert_eq!(
            arguments,
            [
                Path::new("/usr/bin/mangohud").as_os_str(),
                Path::new("/tmp/proton").as_os_str(),
                OsStr::new("run")
            ]
        );

        let only_mangohud = wrap_launch_tools(base(), None, Some(Path::new("/usr/bin/mangohud")));
        assert_eq!(only_mangohud.get_program(), "/usr/bin/mangohud");
        assert_eq!(
            only_mangohud.get_args().collect::<Vec<_>>(),
            [Path::new("/tmp/proton").as_os_str(), OsStr::new("run")]
        );

        let only_gamemode =
            wrap_launch_tools(base(), Some(Path::new("/usr/bin/gamemoderun")), None);
        assert_eq!(only_gamemode.get_program(), "/usr/bin/gamemoderun");
        assert_eq!(
            only_gamemode.get_args().collect::<Vec<_>>(),
            [Path::new("/tmp/proton").as_os_str(), OsStr::new("run")]
        );

        let plain = wrap_launch_tools(base(), None, None);
        assert_eq!(plain.get_program(), "/tmp/proton");
    }

    #[test]
    fn companion_app_is_started_and_validated() {
        let mut options = test_options();
        let waited = std::cell::Cell::new(0);
        start_companion(&options, |wait| waited.set(wait)).expect("no companion app is a no-op");
        assert_eq!(waited.get(), 0);

        options.companion_app = Some(PathBuf::from("/nonexistent/haulnix-companion"));
        let error = start_companion(&options, |_| {}).expect_err("missing companion app");
        assert!(format!("{error:#}").contains("companion app was not found"));

        let root = std::env::temp_dir().join(format!(
            "haulnix-companion-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("companion");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&script, permissions).unwrap();
        }
        options.companion_app = Some(script);
        options.companion_wait = 0;
        start_companion(&options, |_| panic!("zero delay must not wait"))
            .expect("start test companion script");
        let _ = std::fs::remove_dir_all(&root);
    }
}
