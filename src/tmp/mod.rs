//! TruckersMP client API access, manifest tracking and file downloads.

mod api;
mod download;
mod manifest;

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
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
