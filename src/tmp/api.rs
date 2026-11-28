use std::io::Read;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::model::Game;

use super::{
    MAX_TEXT_RESPONSE_BYTES, RemoteFile, USER_AGENT, api_agent, api_base, content_length, files_url,
};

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

    if let Some(length) = content_length(response.headers())
        && length > MAX_TEXT_RESPONSE_BYTES
    {
        bail!("response from {url} is too large ({length} bytes, limit {MAX_TEXT_RESPONSE_BYTES})");
    }

    // `read_to_end` with a bounded reader keeps a missing or lying
    // Content-Length from causing an unbounded allocation.
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_TEXT_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .with_context(|| format!("could not read the response from {url}"))?;
    if body.len() as u64 > MAX_TEXT_RESPONSE_BYTES {
        bail!("response from {url} exceeds the {MAX_TEXT_RESPONSE_BYTES}-byte limit");
    }

    String::from_utf8(body).with_context(|| format!("response from {url} is not valid UTF-8"))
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
