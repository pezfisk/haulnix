use anyhow::{Context, Result, anyhow, bail};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::config::Config as UreqConfig;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Error as UreqError};

use crate::model::Game;

const USER_AGENT: &str = concat!("truckersmp-linux/", env!("CARGO_PKG_VERSION"));

/// The TruckersMP CDN currently resolves to Cloudflare addresses in the
/// 188.114.96.0/20 range, which some networks drop entirely. The main
/// truckersmp.com zone uses different Cloudflare edge addresses that are
/// reachable. Cloudflare serves any proxied host from any edge address, so we
/// can use those addresses for the CDN while keeping the CDN hostname for SNI
/// and certificate validation.
const KNOWN_CLOUDFLARE_IPS: [&str; 3] = ["104.26.10.43", "104.26.11.43", "172.67.73.225"];

#[derive(Debug)]
struct TmpResolver {
    inner: DefaultResolver,
    alternates: Vec<SocketAddr>,
}

impl TmpResolver {
    fn new() -> Self {
        let mut ips: Vec<IpAddr> = Vec::new();

        if let Ok(value) = std::env::var("TMP_CDN_IPS") {
            for part in value.split(',') {
                if let Ok(ip) = part.trim().parse::<IpAddr>() {
                    ips.push(ip);
                }
            }
        }

        // Resolve a hostname from the main (working) Cloudflare zone. This
        // adapts to Cloudflare's address changes when DNS is available.
        for host in ["truckersmp.com", "api.truckersmp.com"] {
            if let Ok(addresses) = (host, 443).to_socket_addrs() {
                for address in addresses {
                    ips.push(address.ip());
                }
            }
        }

        for ip in KNOWN_CLOUDFLARE_IPS {
            if let Ok(ip) = ip.parse::<IpAddr>() {
                ips.push(ip);
            }
        }

        let mut seen = std::collections::HashSet::new();
        let alternates = ips
            .into_iter()
            .filter(|ip| ip.is_ipv4())
            .filter(|ip| seen.insert(*ip))
            .map(|ip| SocketAddr::new(ip, 443))
            .collect();

        Self {
            inner: DefaultResolver::default(),
            alternates,
        }
    }
}

impl Resolver for TmpResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &UreqConfig,
        timeout: NextTimeout,
    ) -> std::result::Result<ResolvedSocketAddrs, UreqError> {
        let host = uri.host().unwrap_or_default();
        let is_cdn = matches!(
            host,
            "update.ets2mp.com"
                | "download.ets2mp.com"
                | "download-new.ets2mp.com"
                | "failover.truckersmp.com"
        );

        let port = uri.port_u16().unwrap_or(443);
        let mut result = self.empty();

        if is_cdn {
            for address in &self.alternates {
                result.push(SocketAddr::new(address.ip(), port));
            }
        }

        match self.inner.resolve(uri, config, timeout) {
            Ok(addresses) => {
                for address in &addresses {
                    if !result.iter().any(|existing| existing == address) {
                        result.push(*address);
                    }
                }
            }
            Err(error) => {
                if !is_cdn || result.is_empty() {
                    return Err(error);
                }
            }
        }

        if result.is_empty() {
            return Err(UreqError::HostNotFound);
        }
        Ok(result)
    }
}

fn agent_with_config(config: UreqConfig) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), TmpResolver::new())
}

fn api_agent() -> Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            let config = Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(20)))
                .https_only(false)
                .build();
            agent_with_config(config)
        })
        .clone()
}

fn download_agent() -> Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            let config = Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(20)))
                // Large client files must not be limited by a short global
                // budget, but the transfer still needs an upper bound.
                .timeout_global(Some(Duration::from_secs(30 * 60)))
                .https_only(false)
                .build();
            agent_with_config(config)
        })
        .clone()
}

fn files_url() -> String {
    std::env::var("TMP_FILES_URL")
        .unwrap_or_else(|_| "https://update.ets2mp.com/files.json".to_string())
}

fn download_bases() -> Vec<String> {
    if let Ok(value) = std::env::var("TMP_DOWNLOAD_URL") {
        return value
            .split(',')
            .map(|part| part.trim().trim_end_matches('/').to_string())
            .filter(|part| !part.is_empty())
            .collect();
    }
    vec![
        "https://download.ets2mp.com".to_string(),
        "https://download-new.ets2mp.com".to_string(),
    ]
}

fn api_base() -> String {
    std::env::var("TMP_API_URL")
        .unwrap_or_else(|_| "https://api.truckersmp.com/v2".to_string())
        .trim_end_matches('/')
        .to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteFile {
    pub md5: String,
    pub path: String,
}

impl RemoteFile {
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

#[derive(Debug, Deserialize)]
struct FileListResponse {
    #[serde(rename = "Files", alias = "files")]
    files: Vec<RawRemoteFile>,
}

#[derive(Debug, Deserialize)]
struct RawRemoteFile {
    #[serde(rename = "Md5", alias = "md5", alias = "MD5")]
    md5: String,
    #[serde(
        rename = "FilePath",
        alias = "filepath",
        alias = "filePath",
        alias = "file_path"
    )]
    file_path: String,
}

pub fn fetch_file_list() -> Result<Vec<RemoteFile>> {
    let url = files_url();
    let body = fetch_text(&url)
        .with_context(|| format!("could not reach the TruckersMP update server ({url})"))?;
    let response: FileListResponse = serde_json::from_str(&body)
        .context("the TruckersMP update server returned invalid JSON")?;

    if response.files.is_empty() {
        bail!("the TruckersMP update server returned an empty file list");
    }

    let mut files = Vec::with_capacity(response.files.len());
    for raw in response.files {
        let path = normalize_remote_path(&raw.file_path)
            .with_context(|| format!("invalid path in file list: {}", raw.file_path))?;
        if raw.md5.trim().is_empty() {
            bail!("missing MD5 checksum for {path}");
        }
        files.push(RemoteFile {
            md5: raw.md5.trim().to_ascii_lowercase(),
            path,
        });
    }
    Ok(files)
}

fn normalize_remote_path(raw: &str) -> Result<String> {
    let raw = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for part in raw.trim_start_matches('/').split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            bail!("path traversal is not allowed");
        }
        if part.contains(':') {
            bail!("drive letters are not allowed");
        }
        parts.push(part);
    }
    if parts.is_empty() {
        bail!("empty path");
    }
    Ok(parts.join("/"))
}

fn fetch_text(url: &str) -> Result<String> {
    let mut response = api_agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("request to {url} failed"))?;
    response
        .body_mut()
        .read_to_string()
        .with_context(|| format!("could not read the response from {url}"))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClientInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub supported_game_version: String,
    #[serde(default)]
    pub supported_ats_game_version: String,
}

impl ClientInfo {
    pub fn supported_version(&self, game: Game) -> &str {
        match game {
            Game::Ets2 => &self.supported_game_version,
            Game::Ats => &self.supported_ats_game_version,
        }
    }
}

pub fn fetch_client_info() -> Result<ClientInfo> {
    let url = format!("{}/version", api_base());
    let body = fetch_text(&url).with_context(|| "could not reach the TruckersMP API")?;
    let info: ClientInfo =
        serde_json::from_str(&body).with_context(|| "the TruckersMP API returned invalid JSON")?;
    if info.name.trim().is_empty() {
        bail!("the TruckersMP API returned an empty client version");
    }
    Ok(info)
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Server {
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub shortname: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub players: i64,
    #[serde(default)]
    pub queue: i64,
    #[serde(default)]
    pub maxplayers: i64,
    #[serde(default)]
    pub speedlimiter: i64,
    #[serde(default)]
    pub collisions: bool,
    #[serde(default)]
    pub promods: bool,
    #[serde(default)]
    pub event: bool,
}

#[derive(Debug, Deserialize)]
struct ServersResponse {
    #[serde(default)]
    response: Vec<Server>,
}

pub fn fetch_servers() -> Result<Vec<Server>> {
    let url = format!("{}/servers", api_base());
    let body = fetch_text(&url).with_context(|| "could not reach the TruckersMP API")?;
    let response: ServersResponse = serde_json::from_str(&body)
        .with_context(|| "the TruckersMP API returned an invalid server list")?;
    Ok(response.response)
}

#[derive(Clone, Debug)]
pub struct SyncEvent {
    pub status: String,
    pub fraction: f32,
}

#[derive(Clone, Debug, Default)]
pub struct SyncOutcome {
    pub total: usize,
    pub downloaded: usize,
    pub up_to_date: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ModCheck {
    pub outdated: usize,
    pub missing: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Manifest {
    synced_at: u64,
    files: Vec<RemoteFile>,
}

fn manifest_path(mod_dir: &Path) -> PathBuf {
    mod_dir.join(".truckersmp-linux-manifest.json")
}

pub fn local_mod_present(mod_dir: &Path, game: Game) -> bool {
    mod_dir.join(game.core_dll()).is_file()
}

/// Compare the local mod directory with the files published by TruckersMP.
pub fn check<F>(mod_dir: &Path, mut progress: F) -> Result<ModCheck>
where
    F: FnMut(SyncEvent),
{
    progress(SyncEvent {
        status: "Fetching TruckersMP file list…".to_string(),
        fraction: 0.05,
    });
    let files = fetch_file_list()?;
    let total = files.len();
    let mut result = ModCheck::default();

    for (index, file) in files.iter().enumerate() {
        if index % 8 == 0 || index + 1 == total {
            progress(SyncEvent {
                status: format!("Checking client files… {}/{}", index + 1, total),
                fraction: 0.05 + 0.95 * (index as f32 / total as f32),
            });
        }
        let local = mod_dir.join(&file.path);
        if !local.is_file() {
            result.missing += 1;
            continue;
        }
        match hash_file(&local) {
            Ok(hash) if hash.eq_ignore_ascii_case(&file.md5) => {}
            Ok(_) => result.outdated += 1,
            Err(_) => result.outdated += 1,
        }
    }

    progress(SyncEvent {
        status: "Client check complete".to_string(),
        fraction: 1.0,
    });
    Ok(result)
}

/// Download missing or changed TruckersMP client files.
pub fn sync<F>(mod_dir: &Path, mut progress: F) -> Result<SyncOutcome>
where
    F: FnMut(SyncEvent),
{
    progress(SyncEvent {
        status: "Fetching TruckersMP file list…".to_string(),
        fraction: 0.02,
    });
    let files = fetch_file_list()?;
    if files.is_empty() {
        bail!("TruckersMP published an empty file list");
    }
    fs::create_dir_all(mod_dir)
        .with_context(|| format!("could not create {}", mod_dir.display()))?;

    let total = files.len();
    let mut outcome = SyncOutcome {
        total,
        ..SyncOutcome::default()
    };
    let mut downloads = Vec::new();

    for (index, file) in files.iter().enumerate() {
        if index % 8 == 0 || index + 1 == total {
            progress(SyncEvent {
                status: format!("Checking local client files… {}/{}", index + 1, total),
                fraction: 0.02 + 0.08 * (index as f32 / total as f32),
            });
        }
        let local = mod_dir.join(&file.path);
        let matches = local.is_file()
            && hash_file(&local)
                .map(|hash| hash.eq_ignore_ascii_case(&file.md5))
                .unwrap_or(false);
        if matches {
            outcome.up_to_date += 1;
        } else {
            downloads.push(file.clone());
        }
    }

    let download_count = downloads.len();
    for (index, file) in downloads.iter().enumerate() {
        let base_fraction = if download_count == 0 {
            1.0
        } else {
            0.1 + 0.9 * (index as f32 / download_count as f32)
        };
        let span = if download_count == 0 {
            0.0
        } else {
            0.9 / download_count as f32
        };
        let destination = mod_dir.join(&file.path);
        progress(SyncEvent {
            status: format!(
                "Downloading {} ({}/{})",
                file.file_name(),
                index + 1,
                download_count
            ),
            fraction: base_fraction,
        });

        let bytes = download_file(file, &destination, |fraction| {
            progress(SyncEvent {
                status: format!(
                    "Downloading {} ({}/{})",
                    file.file_name(),
                    index + 1,
                    download_count
                ),
                fraction: base_fraction + span * fraction,
            });
        })
        .with_context(|| format!("could not download {}", file.path))?;

        outcome.downloaded += 1;
        outcome.bytes += bytes;
    }

    let manifest = Manifest {
        synced_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0),
        files,
    };
    let text = serde_json::to_string_pretty(&manifest)?;
    let temporary = manifest_path(mod_dir).with_extension("json.tmp");
    fs::write(&temporary, text)
        .with_context(|| format!("could not write {}", temporary.display()))?;
    fs::rename(&temporary, manifest_path(mod_dir))
        .with_context(|| "could not save the client manifest")?;

    progress(SyncEvent {
        status: "TruckersMP client is up to date".to_string(),
        fraction: 1.0,
    });
    Ok(outcome)
}

fn download_file<F>(file: &RemoteFile, destination: &Path, mut progress: F) -> Result<u64>
where
    F: FnMut(f32),
{
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }

    let mut last_error = None;
    for base in download_bases() {
        let url = format!(
            "{}/files/{}",
            base.trim_end_matches('/'),
            file.path.trim_start_matches('/')
        );
        match download_one(&url, file, destination, &mut progress) {
            Ok(bytes) => return Ok(bytes),
            Err(error) => last_error = Some(error),
        }
    }

    Err(last_error.unwrap_or_else(|| anyhow!("no download server is configured")))
}

fn download_one<F>(
    url: &str,
    file: &RemoteFile,
    destination: &Path,
    progress: &mut F,
) -> Result<u64>
where
    F: FnMut(f32),
{
    let mut response = download_agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("request to {url} failed"))?;

    let expected_size = response
        .headers()
        .get("Content-Length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());

    let temporary = PathBuf::from(format!("{}.part", destination.display()));
    let mut output = File::create(&temporary)
        .with_context(|| format!("could not create {}", temporary.display()))?;
    let mut reader = response.body_mut().as_reader();
    let mut hasher = Md5::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    let mut last_update = Instant::now();

    let read_result = (|| -> Result<()> {
        loop {
            let read = reader
                .read(&mut buffer)
                .with_context(|| format!("error while downloading {url}"))?;
            if read == 0 {
                break;
            }
            output
                .write_all(&buffer[..read])
                .with_context(|| format!("could not write {}", temporary.display()))?;
            hasher.update(&buffer[..read]);
            total += read as u64;
            if last_update.elapsed() >= Duration::from_millis(100) {
                last_update = Instant::now();
                let fraction = expected_size
                    .filter(|size| *size > 0)
                    .map(|size| (total as f32 / size as f32).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                progress(fraction);
            }
        }
        output
            .flush()
            .with_context(|| format!("could not write {}", temporary.display()))?;
        Ok(())
    })();

    if let Err(error) = read_result {
        drop(output);
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    drop(output);

    let digest = hex_digest(hasher.finalize());
    if !digest.eq_ignore_ascii_case(&file.md5) {
        let _ = fs::remove_file(&temporary);
        bail!(
            "checksum mismatch for {} (expected {}, got {})",
            file.path,
            file.md5,
            digest
        );
    }

    if let Some(size) = expected_size
        && total != size
    {
        let _ = fs::remove_file(&temporary);
        bail!(
            "incomplete download for {} (expected {size} bytes, got {total})",
            file.path
        );
    }

    fs::rename(&temporary, destination)
        .with_context(|| format!("could not move the download into {}", destination.display()))?;
    progress(1.0);
    Ok(total)
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let mut hasher = Md5::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("could not read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_digest(hasher.finalize()))
}

pub const D3DCOMPILER_MD5: &str = "b2cc65e1930e75f563078c6a20221b37";
const D3DCOMPILER_URL: &str = "https://github.com/ImagingSIMS/ImagingSIMS/raw/162e4b02445c1fb621ce81c2bdf82a7870a3fd2a/Redist/x64/d3dcompiler_47.dll";

/// The TruckersMP overlay uses D3D11 and compiles its own shaders. Proton's
/// vkd3d shader compiler crashes on them, so the launcher supplies Microsoft's
/// native 64-bit d3dcompiler_47.dll (the same file truckersmp-cli uses).
pub fn fetch_d3dcompiler(cache_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(cache_dir)
        .with_context(|| format!("could not create {}", cache_dir.display()))?;
    let path = cache_dir.join("d3dcompiler_47.dll");

    if let Ok(hash) = hash_file(&path)
        && hash.eq_ignore_ascii_case(D3DCOMPILER_MD5)
    {
        return Ok(path);
    }

    let url = std::env::var("TMP_D3DCOMPILER_URL").unwrap_or_else(|_| D3DCOMPILER_URL.to_string());
    let remote = RemoteFile {
        md5: D3DCOMPILER_MD5.to_string(),
        path: "d3dcompiler_47.dll".to_string(),
    };
    let mut progress = |_fraction: f32| {};
    download_one(&url, &remote, &path, &mut progress).with_context(|| {
        format!("could not download the native Direct3D shader compiler from {url}")
    })?;
    Ok(path)
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    let mut text = String::with_capacity(digest.as_ref().len() * 2);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::normalize_remote_path;

    #[test]
    fn normalizes_remote_paths() {
        assert_eq!(
            normalize_remote_path("/core_ets2mp.dll").unwrap(),
            "core_ets2mp.dll"
        );
        assert_eq!(
            normalize_remote_path("data\\test.adb").unwrap(),
            "data/test.adb"
        );
        assert_eq!(normalize_remote_path("//data//x").unwrap(), "data/x");
    }

    #[test]
    fn rejects_traversal() {
        assert!(normalize_remote_path("/../../etc/passwd").is_err());
        assert!(normalize_remote_path("C:\\evil.dll").is_err());
        assert!(normalize_remote_path("/").is_err());
    }
}
