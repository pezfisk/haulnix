//! Installed-package manifest stored inside the game mod directory.
//!
//! The manifest keeps the launcher's ownership information: which files a
//! package installed, their hashes and where they came from. Uninstalling only
//! removes files recorded here, and only when their size and hash still match.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::util::{modified_nanos, safe_relative_path, write_atomic};

pub const MANIFEST_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = ".haulnix-mods.json";
/// The manifest name used before the project was renamed in 0.2.0.
const LEGACY_MANIFEST_FILE: &str = ".truckersmp-linux-mods.json";

/// One file installed by a package, relative to the mod directory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    /// Modification time in nanoseconds at install time, used to skip hashing
    /// unchanged files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<u64>,
}

/// Where a package came from.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ModSource {
    #[serde(default)]
    pub name: String,
}

/// One installed mod package.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledPackage {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub source: ModSource,
    #[serde(default)]
    pub files: Vec<InstalledFile>,
}

/// The manifest document.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub packages: Vec<InstalledPackage>,
}

/// How a recorded file looks on disk now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    Missing,
    Modified,
    Unchanged,
}

pub fn manifest_path(mod_dir: &Path) -> PathBuf {
    mod_dir.join(MANIFEST_FILE)
}

/// Load the manifest. A missing, malformed or newer manifest is treated as
/// empty rather than risking changes based on data we do not understand.
pub fn load(mod_dir: &Path) -> Manifest {
    for path in [manifest_path(mod_dir), mod_dir.join(LEGACY_MANIFEST_FILE)] {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        return match serde_json::from_str::<Manifest>(&text) {
            Ok(manifest) if manifest.version <= MANIFEST_VERSION => manifest,
            _ => Manifest::default(),
        };
    }
    Manifest::default()
}

/// Save the manifest atomically with a flushed temporary file and rename.
pub fn save(mod_dir: &Path, manifest: &Manifest) -> Result<()> {
    let mut document = manifest.clone();
    // Always stamp the schema version this binary writes. Otherwise a first
    // install would save version 0 and the "newer manifest" guard would never
    // work for files produced here.
    document.version = MANIFEST_VERSION;
    let text = serde_json::to_string_pretty(&document)?;
    write_atomic(&manifest_path(mod_dir), text.as_bytes())?;
    // The renamed file supersedes the pre-0.2.0 manifest once it is written.
    let _ = fs::remove_file(mod_dir.join(LEGACY_MANIFEST_FILE));
    Ok(())
}

pub fn find<'a>(manifest: &'a Manifest, id: &str) -> Option<&'a InstalledPackage> {
    manifest.packages.iter().find(|package| package.id == id)
}

/// Insert `package`, replacing an earlier package with the same id. Returns
/// the previous entry, if any.
pub fn insert(manifest: &mut Manifest, package: InstalledPackage) -> Option<InstalledPackage> {
    let previous = manifest
        .packages
        .iter()
        .position(|candidate| candidate.id == package.id)
        .map(|index| manifest.packages.remove(index));
    manifest.packages.push(package);
    previous
}

pub fn remove(manifest: &mut Manifest, id: &str) -> Option<InstalledPackage> {
    let index = manifest
        .packages
        .iter()
        .position(|package| package.id == id)?;
    Some(manifest.packages.remove(index))
}

/// Hash a file with SHA-256 and return the digest, size and modification time.
pub fn hash_file(path: &Path) -> Result<(String, u64, Option<u64>)> {
    crate::util::hash_file::<Sha256>(path)
}

/// Compare a recorded file with the current file on disk.
pub fn file_state(mod_dir: &Path, file: &InstalledFile, verify_hash: bool) -> FileState {
    let Some(relative) = safe_relative_path(&file.path) else {
        return FileState::Modified;
    };
    let path = mod_dir.join(relative);
    let Ok(metadata) = fs::metadata(&path) else {
        return FileState::Missing;
    };
    if !metadata.is_file() {
        return FileState::Modified;
    }
    if metadata.len() != file.size {
        return FileState::Modified;
    }
    if !verify_hash {
        // The list view must not hash multi-gigabyte packages on the UI
        // thread. A copy or edit changes the size or mtime; a content change
        // that preserves both is caught by the verified uninstall path.
        return if file
            .modified
            .is_some_and(|recorded| modified_nanos(&metadata) == Some(recorded))
        {
            FileState::Unchanged
        } else {
            FileState::Modified
        };
    }
    match hash_file(&path) {
        Ok((hash, _, _)) if hash.eq_ignore_ascii_case(&file.sha256) => FileState::Unchanged,
        _ => FileState::Modified,
    }
}

/// Build an id for a local package. The id deliberately excludes the version
/// so a newer release replaces the old one instead of creating a duplicate.
pub fn local_id(title: &str, file_name: &str) -> String {
    if !title.trim().is_empty() {
        return format!("local:{}", slug(title));
    }
    format!("local:{}", slug(file_name))
}

fn slug(value: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for character in value.trim().to_lowercase().chars() {
        if character.is_alphanumeric() {
            slug.push(character);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "package".to_string()
    } else {
        slug.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FileState, InstalledFile, InstalledPackage, MANIFEST_VERSION, Manifest, ModSource,
        file_state, hash_file, insert, load, local_id, manifest_path, remove, save,
    };
    use crate::mods::test_support::TempDir;
    use crate::util::safe_relative_path;
    use std::fs;

    fn package(id: &str, path: &str, hash: &str, size: u64) -> InstalledPackage {
        InstalledPackage {
            id: id.to_string(),
            title: "Test".to_string(),
            version: "1".to_string(),
            author: "Author".to_string(),
            game_versions: vec!["1.53.*".to_string()],
            source: ModSource {
                name: "test.scs".to_string(),
            },
            files: vec![InstalledFile {
                path: path.to_string(),
                sha256: hash.to_string(),
                size,
                modified: None,
            }],
        }
    }

    #[test]
    fn reads_and_replaces_the_legacy_manifest() {
        let temp = TempDir::new("legacy");
        let mut manifest = Manifest {
            version: MANIFEST_VERSION,
            packages: Vec::new(),
        };
        insert(&mut manifest, package("local:old", "old.scs", "abc", 3));
        let legacy = temp.path().join(".truckersmp-linux-mods.json");
        fs::write(
            &legacy,
            serde_json::to_string_pretty(&manifest).expect("serialize legacy manifest"),
        )
        .expect("write legacy manifest");

        let loaded = load(temp.path());
        assert_eq!(loaded.packages.len(), 1);
        assert!(!manifest_path(temp.path()).exists());

        save(temp.path(), &loaded).expect("save manifest");
        assert!(manifest_path(temp.path()).exists());
        assert!(!legacy.exists());
    }

    #[test]
    fn round_trips_and_replaces_packages() {
        let temp = TempDir::new("round-trip");
        let mut manifest = Manifest {
            version: MANIFEST_VERSION,
            packages: Vec::new(),
        };
        insert(&mut manifest, package("local:test", "test.scs", "abc", 3));
        save(temp.path(), &manifest).expect("save manifest");

        let loaded = load(temp.path());
        assert_eq!(loaded.version, MANIFEST_VERSION);
        assert_eq!(loaded.packages.len(), 1);
        assert_eq!(loaded.packages[0].id, "local:test");
        assert!(manifest_path(temp.path()).is_file());

        let previous = insert(&mut manifest, package("local:test", "test.scs", "def", 4));
        assert_eq!(previous.expect("replaced").files[0].sha256, "abc");
        assert_eq!(manifest.packages.len(), 1);

        let removed = remove(&mut manifest, "local:test").expect("remove");
        assert_eq!(removed.id, "local:test");
        assert!(manifest.packages.is_empty());
    }

    #[test]
    fn invalid_or_newer_manifests_are_ignored() {
        let temp = TempDir::new("invalid");
        fs::write(manifest_path(temp.path()), "{not json").unwrap();
        assert_eq!(load(temp.path()).packages.len(), 0);

        fs::write(
            manifest_path(temp.path()),
            r#"{"version":99,"packages":[{"id":"x","title":"y"}]}"#,
        )
        .unwrap();
        assert_eq!(load(temp.path()).packages.len(), 0);
    }

    #[test]
    fn checks_files_by_size_hash_and_mtime() {
        let temp = TempDir::new("verify");
        let path = temp.path().join("a.scs");
        fs::write(&path, b"payload").unwrap();
        let (hash, size, modified) = hash_file(&path).expect("hash");

        let file = InstalledFile {
            path: "a.scs".to_string(),
            sha256: hash.clone(),
            size,
            modified,
        };
        assert_eq!(file_state(temp.path(), &file, false), FileState::Unchanged);
        assert_eq!(file_state(temp.path(), &file, true), FileState::Unchanged);

        let wrong = InstalledFile {
            sha256: "0000".to_string(),
            ..file.clone()
        };
        assert_eq!(file_state(temp.path(), &wrong, true), FileState::Modified);

        // Change the length too: some CI filesystems only expose whole-second
        // mtimes, so a same-size rewrite can look unchanged to the fast path.
        fs::write(&path, b"changed!").unwrap();
        assert_eq!(file_state(temp.path(), &file, false), FileState::Modified);
        fs::remove_file(&path).unwrap();
        assert_eq!(file_state(temp.path(), &file, false), FileState::Missing);
    }

    #[test]
    fn rejects_unsafe_manifest_paths() {
        assert!(safe_relative_path("a.scs").is_some());
        assert!(safe_relative_path("pack/a.scs").is_some());
        assert!(safe_relative_path("").is_none());
        assert!(safe_relative_path("/etc/passwd").is_none());
        assert!(safe_relative_path("../a.scs").is_none());
        assert!(safe_relative_path("a/../../b.scs").is_none());
        assert!(safe_relative_path("./a.scs").is_none());
    }

    #[test]
    fn builds_stable_local_ids() {
        assert_eq!(local_id("My Mod", "x.scs"), "local:my-mod");
        assert_eq!(local_id("", "My Mod.scs"), "local:my-mod-scs");
        assert_eq!(local_id("", ""), "local:package");
    }
}
