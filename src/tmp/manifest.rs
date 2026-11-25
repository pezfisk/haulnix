use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::model::Game;

use super::RemoteFile;
use super::api::fetch_file_list;
use super::download::{download_file, hash_file};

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
