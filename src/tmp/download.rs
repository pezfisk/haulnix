//! Client file downloads and hashing.
//!
//! # Integrity and trust model
//!
//! TruckersMP's file list only publishes an MD5 checksum for each client
//! file, and the launcher verifies downloads against exactly that value. MD5
//! is not collision-resistant, so this detects corruption and accidental
//! mismatches, but it is not a modern authenticity primitive. Changing the
//! algorithm would require a protocol change, which the upstream service does
//! not offer, so the decision here is to keep the protocol and document the
//! trade-off rather than silently weakening or bypassing verification.
//!
//! The overlay also needs Microsoft's native `d3dcompiler_47.dll`, which is
//! not hosted by TruckersMP. It is fetched from a single, pinned commit of the
//! third-party `ImagingSIMS/ImagingSIMS` repository (see `D3DCOMPILER_COMMIT`)
//! and checked against a pinned MD5. `TMP_D3DCOMPILER_URL` can point at a
//! trusted mirror for packaging or offline installs; the checksum is still
//! enforced either way. This is a deliberate, documented packaging and trust
//! trade-off, not an upstream protocol requirement.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use md5::{Digest, Md5};

use super::{
    MAX_DOWNLOAD_BYTES, RemoteFile, USER_AGENT, byte_fraction, content_length, download_agent,
    download_bases,
};

/// Size of the heap buffer used for hashing and streaming downloads.
const COPY_BUFFER_BYTES: usize = 64 * 1024;

pub(super) fn download_file<F>(
    file: &RemoteFile,
    destination: &Path,
    budget: u64,
    mut progress: F,
) -> Result<u64>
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
            encode_url_path(file.path.trim_start_matches('/'))
        );
        match download_one(&url, file, destination, budget, &mut progress) {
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
    budget: u64,
    progress: &mut F,
) -> Result<u64>
where
    F: FnMut(f32),
{
    let limit = budget.min(MAX_DOWNLOAD_BYTES);
    let mut response = download_agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("request to {url} failed"))?;

    let expected_size = content_length(response.headers());
    if let Some(size) = expected_size
        && size > limit
    {
        bail!(
            "download of {} is too large ({size} bytes, limit {limit})",
            file.path
        );
    }

    let temporary = part_path(destination);
    let mut output = File::create(&temporary)
        .with_context(|| format!("could not create {}", temporary.display()))?;
    let mut reader = response.body_mut().as_reader();
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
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
            total = total.saturating_add(read as u64);
            if total > limit {
                bail!("download of {} exceeds the {limit}-byte limit", file.path);
            }
            output
                .write_all(&buffer[..read])
                .with_context(|| format!("could not write {}", temporary.display()))?;
            hasher.update(&buffer[..read]);
            if last_update.elapsed() >= Duration::from_millis(100) {
                last_update = Instant::now();
                let fraction = expected_size
                    .filter(|size| *size > 0)
                    .map(|size| byte_fraction(total, size))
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

/// Build the temporary `.part` path from the destination's `OsStr`, so a
/// non-UTF-8 filename is preserved byte-for-byte instead of going through the
/// lossy `Path::display` conversion.
fn part_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

/// Percent-encode a remote path for use in a URL. `/` is kept as a separator;
/// everything outside the RFC 3986 unreserved set (including spaces and
/// non-ASCII UTF-8 bytes) is escaped.
fn encode_url_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                encoded.push(byte as char);
            }
            _ => {
                use std::fmt::Write as _;
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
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
/// Pinned commit in the third-party repository that hosts the redistributable
/// DLL. Changing this or [`D3DCOMPILER_MD5`] is a supply-chain decision.
const D3DCOMPILER_COMMIT: &str = "162e4b02445c1fb621ce81c2bdf82a7870a3fd2a";

fn d3dcompiler_url() -> String {
    format!(
        "https://github.com/ImagingSIMS/ImagingSIMS/raw/{D3DCOMPILER_COMMIT}/Redist/x64/d3dcompiler_47.dll"
    )
}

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

    let url = std::env::var("TMP_D3DCOMPILER_URL").unwrap_or_else(|_| d3dcompiler_url());
    let remote = RemoteFile {
        md5: D3DCOMPILER_MD5.to_string(),
        path: "d3dcompiler_47.dll".to_string(),
    };
    let mut progress = |_fraction: f32| {};
    download_one(&url, &remote, &path, MAX_DOWNLOAD_BYTES, &mut progress).with_context(|| {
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
    use super::{encode_url_path, part_path};
    use std::path::Path;

    #[test]
    fn encodes_url_path_segments() {
        assert_eq!(encode_url_path("core_ets2mp.dll"), "core_ets2mp.dll");
        assert_eq!(
            encode_url_path("data/test file.adb"),
            "data/test%20file.adb"
        );
        assert_eq!(encode_url_path("data/é adb.bin"), "data/%C3%A9%20adb.bin");
        assert_eq!(encode_url_path("100%.bin"), "100%25.bin");
        assert_eq!(
            encode_url_path("dir/sub/file+#?.bin"),
            "dir/sub/file%2B%23%3F.bin"
        );
    }

    #[cfg(unix)]
    #[test]
    fn part_path_preserves_non_utf8_names() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let destination = Path::new(OsStr::from_bytes(b"mod/\xff client.bin"));
        let part = part_path(destination);
        assert_eq!(
            part.as_os_str().as_bytes(),
            b"mod/\xff client.bin.part".as_slice()
        );
    }
}
