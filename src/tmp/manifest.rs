use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::model::Game;

use super::MAX_SYNC_BYTES;
use super::RemoteFile;
use super::api::fetch_file_list;
use super::count_fraction;
use super::download::{download_file, hash_file};

/// Current on-disk manifest schema. Older manifests (including ones without a
/// version field) are still read; their entries simply carry no local
/// metadata and therefore take the normal hashing path.
const MANIFEST_VERSION: u32 = 3;
const MANIFEST_FILE: &str = ".truckersmp-linux-manifest.json";
const OBSOLETE_DIR: &str = ".truckersmp-linux-obsolete";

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
    /// Files recorded by the previous manifest that TruckersMP no longer
    /// publishes and that were moved into `.truckersmp-linux-obsolete/`.
    pub archived: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ModCheck {
    pub outdated: usize,
    pub missing: usize,
}

/// One remote file plus the local metadata captured after a successful sync.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct ManifestFile {
    #[serde(default)]
    md5: String,
    #[serde(default)]
    path: String,
    /// Local file size in bytes at the time of the last successful sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    /// Local modification time (nanoseconds since the UNIX epoch) at the last
    /// successful sync. Nanosecond precision avoids a same-second, same-size
    /// edit being mistaken for an unchanged file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    synced_at: u64,
    /// Remote files and their local metadata, keyed by relative `path` when
    /// loaded into a [`CachedFile`] map.
    #[serde(default)]
    files: Vec<ManifestFile>,
}

/// Local metadata from the manifest, used to skip hashing unchanged files.
#[derive(Clone, Debug)]
struct CachedFile {
    md5: String,
    size: u64,
    modified: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LocalStatus {
    Missing,
    UpToDate,
    Outdated,
}

fn manifest_path(mod_dir: &Path) -> PathBuf {
    mod_dir.join(MANIFEST_FILE)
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
    let cache = manifest_cache(load_manifest(mod_dir).as_ref());
    let files = fetch_file_list()?;
    let total = files.len();
    let mut result = ModCheck::default();

    for (index, file) in files.iter().enumerate() {
        if index % 8 == 0 || index + 1 == total {
            progress(SyncEvent {
                status: format!("Checking client files… {}/{}", index + 1, total),
                fraction: 0.05 + 0.95 * count_fraction(index + 1, total),
            });
        }
        match local_status(file, &mod_dir.join(&file.path), cache.get(&file.path)) {
            LocalStatus::Missing => result.missing += 1,
            LocalStatus::UpToDate => {}
            LocalStatus::Outdated => result.outdated += 1,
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
    let previous = load_manifest(mod_dir);
    let cache = manifest_cache(previous.as_ref());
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
                fraction: 0.02 + 0.08 * count_fraction(index + 1, total),
            });
        }
        match local_status(file, &mod_dir.join(&file.path), cache.get(&file.path)) {
            LocalStatus::UpToDate => outcome.up_to_date += 1,
            LocalStatus::Missing | LocalStatus::Outdated => downloads.push(file.clone()),
        }
    }

    let download_count = downloads.len();
    for (index, file) in downloads.iter().enumerate() {
        let base_fraction = if download_count == 0 {
            1.0
        } else {
            0.1 + 0.9 * count_fraction(index, download_count)
        };
        let span = 0.9 * count_fraction(1, download_count);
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

        let remaining = MAX_SYNC_BYTES.saturating_sub(outcome.bytes);
        if remaining == 0 {
            bail!("sync exceeded the {MAX_SYNC_BYTES}-byte download limit");
        }
        let bytes = download_file(file, &destination, remaining, |fraction| {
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

    let now = unix_timestamp();
    let entries: Vec<ManifestFile> = files
        .iter()
        .map(|file| manifest_entry(file, &mod_dir.join(&file.path)))
        .collect();
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        synced_at: now,
        files: entries,
    };
    save_manifest(mod_dir, &manifest)?;

    // Cleanup happens only after a successful sync, and only for paths that
    // the previous manifest recorded. Files that were never recorded are
    // never touched. Archiving is best-effort: if a move fails, the file
    // stays where it is rather than being deleted.
    if let Some(previous) = previous {
        let remote_paths: HashSet<&str> = files.iter().map(|file| file.path.as_str()).collect();
        outcome.archived = archive_obsolete(mod_dir, &previous.files, &remote_paths, now);
    }

    progress(SyncEvent {
        status: "TruckersMP client is up to date".to_string(),
        fraction: 1.0,
    });
    Ok(outcome)
}

fn load_manifest(mod_dir: &Path) -> Option<Manifest> {
    let text = fs::read_to_string(manifest_path(mod_dir)).ok()?;
    let manifest: Manifest = serde_json::from_str(&text).ok()?;
    // A newer schema may mean fields we cannot interpret safely. Treat it as
    // absent instead of acting on entries we do not understand.
    (manifest.version <= MANIFEST_VERSION).then_some(manifest)
}

fn save_manifest(mod_dir: &Path, manifest: &Manifest) -> Result<()> {
    let text = serde_json::to_string_pretty(manifest)?;
    let destination = manifest_path(mod_dir);
    let temporary = destination.with_extension("json.tmp");
    fs::write(&temporary, text)
        .with_context(|| format!("could not write {}", temporary.display()))?;
    fs::rename(&temporary, &destination).with_context(|| "could not save the client manifest")?;
    Ok(())
}

fn manifest_cache(manifest: Option<&Manifest>) -> HashMap<String, CachedFile> {
    let Some(manifest) = manifest else {
        return HashMap::new();
    };
    manifest
        .files
        .iter()
        .filter_map(|file| {
            let (size, modified) = (file.size?, file.modified?);
            if file.md5.is_empty() || safe_relative_path(&file.path).is_none() {
                return None;
            }
            Some((
                file.path.clone(),
                CachedFile {
                    md5: file.md5.clone(),
                    size,
                    modified,
                },
            ))
        })
        .collect()
}

fn manifest_entry(file: &RemoteFile, local: &Path) -> ManifestFile {
    let signature = file_signature(local);
    ManifestFile {
        md5: file.md5.clone(),
        path: file.path.clone(),
        size: signature.map(|(size, _)| size),
        modified: signature.map(|(_, modified)| modified),
    }
}

fn local_status(file: &RemoteFile, local: &Path, cached: Option<&CachedFile>) -> LocalStatus {
    let Ok(metadata) = fs::metadata(local) else {
        return LocalStatus::Missing;
    };
    if !metadata.is_file() {
        return LocalStatus::Missing;
    }
    if cached_metadata_matches(&metadata, cached, &file.md5) {
        return LocalStatus::UpToDate;
    }
    match hash_file(local) {
        Ok(hash) if hash.eq_ignore_ascii_case(&file.md5) => LocalStatus::UpToDate,
        _ => LocalStatus::Outdated,
    }
}

fn cached_metadata_matches(
    metadata: &fs::Metadata,
    cached: Option<&CachedFile>,
    remote_md5: &str,
) -> bool {
    let Some(cached) = cached else {
        return false;
    };
    cached.md5.eq_ignore_ascii_case(remote_md5)
        && metadata.len() == cached.size
        && modified_nanos(metadata) == Some(cached.modified)
}

fn file_signature(path: &Path) -> Option<(u64, u64)> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some((metadata.len(), modified_nanos(&metadata)?))
}

fn modified_nanos(metadata: &fs::Metadata) -> Option<u64> {
    u64::try_from(
        metadata
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos(),
    )
    .ok()
}

/// Accept only plain relative paths. Absolute paths, `..`, `.` and platform
/// prefixes are rejected so a tampered manifest cannot point outside the mod
/// directory.
fn safe_relative_path(path: &str) -> Option<&Path> {
    if path.is_empty() {
        return None;
    }
    let path = Path::new(path);
    if path.is_absolute() || path.has_root() {
        return None;
    }
    let mut saw_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => saw_normal = true,
            _ => return None,
        }
    }
    saw_normal.then_some(path)
}

/// Move files that appeared in the previous manifest but are absent from the
/// new remote list into an archive directory under the mod directory. Returns
/// the number of files archived.
fn archive_obsolete(
    mod_dir: &Path,
    previous: &[ManifestFile],
    remote_paths: &HashSet<&str>,
    timestamp: u64,
) -> usize {
    let Ok(canonical_root) = fs::canonicalize(mod_dir) else {
        return 0;
    };
    let mut archived = 0;
    for entry in previous {
        if remote_paths.contains(entry.path.as_str()) {
            continue;
        }
        let Some(relative) = safe_relative_path(&entry.path) else {
            continue;
        };
        let source = mod_dir.join(relative);
        let Ok(metadata) = fs::symlink_metadata(&source) else {
            continue;
        };
        if !metadata.file_type().is_file() && !metadata.file_type().is_symlink() {
            continue;
        }
        // Follow intermediate symlinks only to verify the file really lives
        // inside the client directory. A symlink pointing outside is left
        // alone rather than moved or followed.
        let Ok(canonical_source) = fs::canonicalize(&source) else {
            continue;
        };
        if !canonical_source.starts_with(&canonical_root) {
            continue;
        }

        let target = mod_dir
            .join(OBSOLETE_DIR)
            .join(timestamp.to_string())
            .join(relative);
        if target.exists() {
            continue;
        }
        let Some(parent) = target.parent() else {
            continue;
        };
        if fs::create_dir_all(parent).is_err() {
            continue;
        }
        if fs::rename(&source, &target).is_ok() {
            archived += 1;
        }
    }
    archived
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        CachedFile, MANIFEST_VERSION, Manifest, ManifestFile, archive_obsolete,
        cached_metadata_matches, file_signature, load_manifest, manifest_cache, manifest_path,
        modified_nanos, safe_relative_path, save_manifest,
    };
    use std::collections::HashSet;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_dir(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "truckersmp-manifest-{}-{name}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn manifest_file(path: &str) -> ManifestFile {
        ManifestFile {
            md5: "abc".to_string(),
            path: path.to_string(),
            size: None,
            modified: None,
        }
    }

    #[test]
    fn manifest_round_trips_local_metadata() {
        let dir = test_dir("round-trip");
        let local = dir.join("data/test.adb");
        fs::create_dir_all(local.parent().unwrap()).unwrap();
        fs::write(&local, b"hello").unwrap();

        let (size, modified) = file_signature(&local).unwrap();
        let manifest = Manifest {
            version: MANIFEST_VERSION,
            synced_at: 42,
            files: vec![ManifestFile {
                md5: "ABCDEF".to_string(),
                path: "data/test.adb".to_string(),
                size: Some(size),
                modified: Some(modified),
            }],
        };
        save_manifest(&dir, &manifest).unwrap();

        let loaded = load_manifest(&dir).expect("manifest should load");
        assert_eq!(loaded.version, MANIFEST_VERSION);
        assert_eq!(loaded.synced_at, 42);
        assert_eq!(loaded.files.len(), 1);
        assert_eq!(loaded.files[0].path, "data/test.adb");
        assert_eq!(loaded.files[0].size, Some(size));
        assert_eq!(loaded.files[0].modified, Some(modified));

        let cache = manifest_cache(Some(&loaded));
        let cached = cache.get("data/test.adb").expect("cached entry");
        assert_eq!(cached.md5, "ABCDEF");
        assert_eq!(cached.size, size);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tolerates_missing_invalid_and_older_manifests() {
        let dir = test_dir("tolerant");
        assert!(load_manifest(&dir).is_none());

        fs::write(manifest_path(&dir), "{not json").unwrap();
        assert!(load_manifest(&dir).is_none());

        fs::write(
            manifest_path(&dir),
            r#"{"synced_at":1,"files":[{"md5":"abc","path":"core.dll"}]}"#,
        )
        .unwrap();
        let loaded = load_manifest(&dir).expect("older manifest should load");
        assert_eq!(loaded.version, 0);
        assert_eq!(loaded.files[0].size, None);
        assert!(manifest_cache(Some(&loaded)).is_empty());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cache_match_requires_md5_size_and_mtime() {
        let dir = test_dir("cache");
        let local = dir.join("core.dll");
        fs::write(&local, b"payload").unwrap();
        let metadata = fs::metadata(&local).unwrap();
        let modified = modified_nanos(&metadata).unwrap();
        let cached = CachedFile {
            md5: "abc".to_string(),
            size: metadata.len(),
            modified,
        };

        assert!(cached_metadata_matches(&metadata, Some(&cached), "ABC"));
        assert!(!cached_metadata_matches(&metadata, Some(&cached), "def"));
        assert!(!cached_metadata_matches(&metadata, None, "abc"));

        let wrong_size = CachedFile {
            size: cached.size + 1,
            ..cached.clone()
        };
        assert!(!cached_metadata_matches(
            &metadata,
            Some(&wrong_size),
            "abc"
        ));

        let wrong_time = CachedFile {
            modified: cached.modified + 1,
            ..cached.clone()
        };
        assert!(!cached_metadata_matches(
            &metadata,
            Some(&wrong_time),
            "abc"
        ));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn validates_manifest_relative_paths() {
        assert!(safe_relative_path("data/test.adb").is_some());
        assert!(safe_relative_path("core_ets2mp.dll").is_some());
        assert!(safe_relative_path("").is_none());
        assert!(safe_relative_path("/etc/passwd").is_none());
        assert!(safe_relative_path("../escape").is_none());
        assert!(safe_relative_path("data/../../escape").is_none());
        assert!(safe_relative_path("./data").is_none());
    }

    #[test]
    fn archives_only_recorded_stale_files() {
        let root = test_dir("archive-root");
        let dir = root.join("mod");
        fs::create_dir_all(dir.join("data")).unwrap();
        let current = dir.join("data/current.adb");
        let stale = dir.join("data/stale.adb");
        let untracked = dir.join("data/untracked.adb");
        fs::write(&current, b"current").unwrap();
        fs::write(&stale, b"stale").unwrap();
        fs::write(&untracked, b"untracked").unwrap();
        let outside = root.join("outside.txt");
        fs::write(&outside, b"keep").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside, dir.join("data/outside-link.adb")).unwrap();
        }

        let previous = vec![
            manifest_file("data/current.adb"),
            manifest_file("data/stale.adb"),
            manifest_file("data/outside-link.adb"),
            manifest_file("../outside.txt"),
            manifest_file("/etc/passwd"),
        ];
        let remote_paths: HashSet<&str> = ["data/current.adb"].into_iter().collect();
        let archived = archive_obsolete(&dir, &previous, &remote_paths, 1234);

        assert_eq!(archived, 1);
        assert!(!stale.exists());
        assert_eq!(
            fs::read(dir.join(".truckersmp-linux-obsolete/1234/data/stale.adb")).unwrap(),
            b"stale"
        );
        assert!(current.exists(), "remote files must stay in place");
        assert!(untracked.exists(), "unrecorded files must not be touched");
        assert!(outside.exists(), "paths outside the mod dir are rejected");
        #[cfg(unix)]
        assert!(
            dir.join("data/outside-link.adb").exists(),
            "symlinks pointing outside the mod dir must not be moved"
        );

        fs::remove_dir_all(&root).unwrap();
    }
}
