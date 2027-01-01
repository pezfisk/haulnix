//! TruckersMP client API access, manifest tracking and file downloads.

mod api;
mod download;
mod manifest;

use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ureq::config::Config as UreqConfig;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Error as UreqError};

pub use api::{ClientInfo, Server, fetch_client_info, fetch_servers};
pub use download::{D3DCOMPILER_MD5, fetch_d3dcompiler, hash_file};
pub use manifest::{SyncEvent, SyncOutcome, check, local_mod_present, sync};

const USER_AGENT: &str = concat!("haulnix/", env!("CARGO_PKG_VERSION"));

/// Maximum size of a JSON API or file-list response (8 MiB). These documents
/// are a few hundred KiB at most; anything larger is treated as hostile or
/// broken rather than buffered without bound.
pub(super) const MAX_TEXT_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// Maximum size of a single downloaded client file (1 GiB). The largest
/// published TruckersMP file is around 280 MiB, so this leaves room for growth
/// while still keeping a misbehaving server from filling the disk with one
/// response.
pub(super) const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;

/// Maximum number of bytes downloaded during one sync (2 GiB). A full client
/// is around 740 MiB, so this leaves room for a complete refresh while still
/// bounding a sync that keeps producing new files.
pub(super) const MAX_SYNC_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Convert a count of completed bytes into a clamped progress fraction.
pub(super) fn byte_fraction(done: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done as f64 / total as f64).clamp(0.0, 1.0) as f32
    }
}

/// Convert a completed item count into a clamped progress fraction.
pub(super) fn count_fraction(done: usize, total: usize) -> f32 {
    let done = u64::try_from(done).unwrap_or(u64::MAX);
    let total = u64::try_from(total).unwrap_or(u64::MAX);
    byte_fraction(done, total)
}

/// Parse a `Content-Length` header without failing the request on bad values.
pub(super) fn content_length(headers: &ureq::http::HeaderMap) -> Option<u64> {
    headers
        .get("Content-Length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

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
    alternates: Vec<IpAddr>,
}

impl TmpResolver {
    fn new() -> Self {
        let mut ips: Vec<IpAddr> = Vec::new();

        if let Ok(value) = std::env::var("HAULNIX_CDN_IPS") {
            for part in value.split(',') {
                if let Ok(ip) = part.trim().parse::<IpAddr>() {
                    ips.push(ip);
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
            .collect();

        // Construction deliberately performs no DNS work. Resolving here
        // would block `--update` on a broken resolver; the inner resolver
        // handles hostnames when a request is actually made.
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

        let port = socket_port(uri);
        let mut result = self.empty();

        if is_cdn {
            for &ip in &self.alternates {
                result.push(SocketAddr::new(ip, port));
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

/// Port to use for alternate CDN addresses. An explicit port wins; otherwise
/// plain `http` uses 80 and everything else uses 443. `http` is only used by
/// local test servers or explicit overrides.
fn socket_port(uri: &ureq::http::Uri) -> u16 {
    let default_port = match uri.scheme_str() {
        Some("http") => 80,
        _ => 443,
    };
    uri.port_u16().unwrap_or(default_port)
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
    std::env::var("HAULNIX_FILES_URL")
        .unwrap_or_else(|_| "https://update.ets2mp.com/files.json".to_string())
}

fn download_bases() -> Vec<String> {
    if let Ok(value) = std::env::var("HAULNIX_DOWNLOAD_URL") {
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
    std::env::var("HAULNIX_API_URL")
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

#[cfg(test)]
mod tests {
    use super::socket_port;
    use ureq::http::Uri;

    #[test]
    fn chooses_the_default_port_from_the_scheme() {
        assert_eq!(
            socket_port(&Uri::from_static("http://example.com/files")),
            80
        );
        assert_eq!(
            socket_port(&Uri::from_static("https://example.com/files")),
            443
        );
        assert_eq!(
            socket_port(&Uri::from_static("http://example.com:8080/files")),
            8080
        );
        assert_eq!(
            socket_port(&Uri::from_static("https://example.com:8443/files")),
            8443
        );
    }
}
