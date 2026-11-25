use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use md5::{Digest, Md5};

use super::{RemoteFile, USER_AGENT, download_agent, download_bases};

pub(super) fn download_file<F>(
    file: &RemoteFile,
    destination: &Path,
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
