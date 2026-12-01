//! Game mod installation: `.scs` packages, archives and the installed manifest.
//!
//! This is deliberately separate from [`crate::tmp`], which manages the
//! TruckersMP client. Game mods live in the game's own `mod` directory inside
//! the Proton prefix, not in the launcher's client directory.

// The engine commit lands before the Mods page; the UI commit removes this.
#![allow(dead_code)]

pub mod archive;
pub mod dirs;
pub mod manifest;
pub mod sii;

#[cfg(test)]
mod test_support;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};

pub use dirs::resolve;
pub use manifest::{InstalledFile, InstalledPackage, ModSource};

/// Progress reported while inspecting, extracting or installing a package.
#[derive(Clone, Debug)]
pub struct ModEvent {
    pub status: String,
    pub fraction: f32,
}

/// One installed package as shown to the UI.
#[derive(Clone, Debug)]
pub struct ModSummary {
    pub id: String,
    pub title: String,
    pub version: String,
    pub author: String,
    pub source: String,
    pub file_count: usize,
    pub missing: usize,
    pub modified: usize,
    pub compatible: Option<bool>,
}

/// Result of a successful install.
#[derive(Clone, Debug)]
pub struct InstallOutcome {
    pub package: InstalledPackage,
    /// Whether an earlier version of the same package was replaced.
    pub replaced: bool,
    /// Files from the previous version moved into the obsolete archive.
    pub archived: usize,
}

/// Result of a successful uninstall.
#[derive(Clone, Debug, Default)]
pub struct UninstallOutcome {
    pub removed: usize,
    pub missing: usize,
}

/// Install a single `.scs` file or a `.zip`/`.7z` pack into `mod_dir`.
///
/// Files are extracted into a staging directory inside `mod_dir`, hashed, and
/// then moved into place. A failed install leaves the previous version intact;
/// the manifest is written last.
pub fn install<F>(path: &Path, mod_dir: &Path, mut progress: F) -> Result<InstallOutcome>
where
    F: FnMut(ModEvent),
{
    if !mod_dir.is_absolute() {
        bail!(
            "the game mod directory must be an absolute path: {}",
            mod_dir.display()
        );
    }
    let metadata =
        fs::metadata(path).with_context(|| format!("could not read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    fs::create_dir_all(mod_dir)
        .with_context(|| format!("could not create {}", mod_dir.display()))?;
    // A previous crash or forced exit can leave a staging directory behind.
    // Nothing else is using it while we hold the mods lock.
    cleanup_staging(mod_dir);

    let staging_path = mod_dir.join(format!(
        ".truckersmp-linux-staging-{}-{}",
        std::process::id(),
        next_staging_id()
    ));
    fs::create_dir_all(&staging_path)
        .with_context(|| format!("could not create {}", staging_path.display()))?;
    let staging = Staging { path: staging_path };

    event(&mut progress, "Inspecting the mod package…", 0.02);
    let package_path = archive::materialize(path, &staging.path)?;
    let inspection = archive::inspect(&package_path)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("mod")
        .to_string();
    let stem = Path::new(&file_name)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or(&file_name)
        .to_string();
    let title = inspection
        .info
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| stem.clone());
    let id = manifest::local_id(&title, &stem);

    let current_manifest = manifest::load(mod_dir);
    check_collisions(&current_manifest, &id, &inspection.files, mod_dir)?;

    event(&mut progress, "Extracting the mod package…", 0.1);
    let extracted = archive::extract_scs(
        &package_path,
        inspection.format,
        &staging.path,
        |fraction| {
            event(
                &mut progress,
                "Extracting the mod package…",
                0.1 + 0.65 * fraction,
            );
        },
    )?;

    let mut installed_files = Vec::with_capacity(extracted.len());
    for file in &extracted {
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .with_context(|| format!("invalid extracted file name {}", file.display()))?
            .to_string();
        let (sha256, size, modified) = manifest::hash_file(file)?;
        installed_files.push(InstalledFile {
            path: name,
            sha256,
            size,
            modified,
        });
    }
    installed_files.sort_by(|left, right| left.path.cmp(&right.path));
    verify_extracted(&inspection.files, &installed_files)?;

    event(&mut progress, "Installing the mod files…", 0.8);
    let mut moved: Vec<PathBuf> = Vec::new();
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (index, file) in extracted.iter().enumerate() {
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid extracted file name")?;
        let target = mod_dir.join(name);
        if target.exists() {
            let backup = staging.path.join(format!("backup-{index}"));
            if let Err(error) = fs::rename(&target, &backup) {
                rollback(&moved, &backups);
                return Err(error)
                    .with_context(|| format!("could not move {} aside", target.display()));
            }
            backups.push((backup, target.clone()));
        }
        if let Err(error) = fs::rename(file, &target) {
            rollback(&moved, &backups);
            return Err(error).with_context(|| format!("could not install {}", target.display()));
        }
        moved.push(target);
    }

    let package = InstalledPackage {
        id: id.clone(),
        title,
        version: inspection.info.version.clone().unwrap_or_default(),
        author: inspection.info.author.clone().unwrap_or_default(),
        game_versions: inspection.info.compatible_versions.clone(),
        source: ModSource { name: file_name },
        files: installed_files,
    };

    let mut updated = current_manifest;
    let previous = manifest::insert(&mut updated, package.clone());
    if let Err(error) = manifest::save(mod_dir, &updated) {
        rollback(&moved, &backups);
        return Err(error);
    }

    let archived = previous
        .as_ref()
        .map(|previous| archive_old_files(mod_dir, previous, &package))
        .unwrap_or(0);

    event(&mut progress, "Mod installed", 1.0);
    // Compatibility is evaluated against game.log.txt when the list is shown.
    Ok(InstallOutcome {
        package,
        replaced: previous.is_some(),
        archived,
    })
}

/// Remove a package installed by this launcher.
///
/// Modified files make the uninstall fail unless `force` is set; this prevents
/// a user's edited package from being deleted by accident.
pub fn uninstall(mod_dir: &Path, id: &str, force: bool) -> Result<UninstallOutcome> {
    let mut current = manifest::load(mod_dir);
    let package = manifest::find(&current, id)
        .cloned()
        .with_context(|| format!("`{id}` is not an installed package"))?;

    let mut modified: Vec<String> = Vec::new();
    for file in &package.files {
        match manifest::file_state(mod_dir, file, true) {
            manifest::FileState::Modified => modified.push(file.path.clone()),
            manifest::FileState::Missing | manifest::FileState::Unchanged => {}
        }
    }
    if !modified.is_empty() && !force {
        bail!(
            "refusing to remove `{}`: these files were modified after installation: {}. Remove them manually or force the uninstall.",
            package.title,
            modified.join(", ")
        );
    }

    // Delete first, then untrack. If a deletion fails the package stays in the
    // manifest, so the user can retry instead of being left with untracked
    // files. If the manifest write fails after deletion, the next uninstall
    // sees the files as missing and finishes the cleanup.
    let mut outcome = UninstallOutcome::default();
    for file in &package.files {
        let Some(relative) = crate::util::safe_relative_path(&file.path) else {
            continue;
        };
        let target = mod_dir.join(relative);
        match fs::remove_file(&target) {
            Ok(()) => outcome.removed += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => outcome.missing += 1,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not remove {}", target.display()));
            }
        }
    }

    manifest::remove(&mut current, id);
    manifest::save(mod_dir, &current)?;
    Ok(outcome)
}

/// List installed packages and reconcile them with the files on disk.
pub fn list(mod_dir: &Path, game_version: Option<&str>) -> Vec<ModSummary> {
    let manifest = manifest::load(mod_dir);
    let mut packages: Vec<ModSummary> = manifest
        .packages
        .into_iter()
        .map(|package| {
            let mut missing = 0;
            let mut modified = 0;
            for file in &package.files {
                match manifest::file_state(mod_dir, file, false) {
                    manifest::FileState::Missing => missing += 1,
                    manifest::FileState::Modified => modified += 1,
                    manifest::FileState::Unchanged => {}
                }
            }
            ModSummary {
                id: package.id,
                title: package.title,
                version: package.version,
                author: package.author,
                source: package.source.name,
                file_count: package.files.len(),
                missing,
                modified,
                compatible: game_version
                    .and_then(|version| sii::compatible(version, &package.game_versions)),
            }
        })
        .collect();
    packages.sort_by(|left, right| {
        left.title
            .to_lowercase()
            .cmp(&right.title.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    packages
}

fn check_collisions(
    manifest: &manifest::Manifest,
    package_id: &str,
    files: &[archive::ArchiveFile],
    mod_dir: &Path,
) -> Result<()> {
    let mut owners: HashMap<&str, &str> = HashMap::new();
    for package in &manifest.packages {
        for file in &package.files {
            owners.insert(file.path.as_str(), package.id.as_str());
        }
    }

    for file in files {
        let target = mod_dir.join(&file.name);
        if !target.exists() {
            continue;
        }
        match owners.get(file.name.as_str()) {
            Some(owner) if *owner == package_id => {}
            Some(owner) => bail!(
                "`{}` is already provided by the installed package `{}`",
                file.name,
                owner
            ),
            None => bail!(
                "`{}` already exists in the mod folder and is not managed by the launcher; remove it first",
                file.name
            ),
        }
    }
    Ok(())
}

fn verify_extracted(expected: &[archive::ArchiveFile], actual: &[InstalledFile]) -> Result<()> {
    let expected: HashMap<&str, u64> = expected
        .iter()
        .map(|file| (file.name.as_str(), file.size))
        .collect();
    let actual_names: HashSet<&str> = actual.iter().map(|file| file.path.as_str()).collect();
    if expected.len() != actual_names.len()
        || !actual_names.iter().all(|name| expected.contains_key(name))
    {
        bail!(
            "the archive produced a different file set than it declared (expected {} files, got {})",
            expected.len(),
            actual_names.len()
        );
    }
    for file in actual {
        if let Some(declared) = expected.get(file.path.as_str())
            && *declared != file.size
        {
            bail!(
                "`{}` is {} bytes but the archive declared {}",
                file.path,
                file.size,
                declared
            );
        }
    }
    Ok(())
}

/// Move files from the previous version that the new version no longer
/// provides into an archive folder instead of deleting them.
fn archive_old_files(
    mod_dir: &Path,
    previous: &InstalledPackage,
    current: &InstalledPackage,
) -> usize {
    let current_paths: HashSet<&str> = current
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let archive_root = mod_dir
        .join(".truckersmp-linux-mods-obsolete")
        .join(crate::util::unix_timestamp().to_string());
    let mut archived = 0;

    for file in &previous.files {
        if current_paths.contains(file.path.as_str()) {
            continue;
        }
        let Some(relative) = crate::util::safe_relative_path(&file.path) else {
            continue;
        };
        let source = mod_dir.join(relative);
        if !source.is_file() {
            continue;
        }
        let target = archive_root.join(relative);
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

fn rollback(moved: &[PathBuf], backups: &[(PathBuf, PathBuf)]) {
    for target in moved.iter().rev() {
        let _ = fs::remove_file(target);
    }
    for (backup, target) in backups.iter().rev() {
        let _ = fs::rename(backup, target);
    }
}

fn event<F: FnMut(ModEvent)>(progress: &mut F, status: &str, fraction: f32) {
    progress(ModEvent {
        status: status.to_string(),
        fraction: fraction.clamp(0.0, 1.0),
    });
}

struct Staging {
    path: PathBuf,
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn next_staging_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn cleanup_staging(mod_dir: &Path) {
    let Ok(entries) = fs::read_dir(mod_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name
            .to_string_lossy()
            .starts_with(".truckersmp-linux-staging-")
            && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{install, list, uninstall};
    use crate::mods::test_support::{TempDir, write_scs, write_zip};
    use std::fs;

    #[test]
    fn install_list_and_uninstall_a_package() {
        let temp = TempDir::new("round-trip");
        let mods = temp.path().join("mod");
        let package = temp.path().join("My Mod.scs");
        write_scs(&package, "My Mod", "1.0", b"one");

        let outcome = install(&package, &mods, |_| {}).expect("install");
        assert!(!outcome.replaced);
        assert_eq!(outcome.package.title, "My Mod");
        assert!(mods.join("My Mod.scs").is_file());
        assert!(mods.join(".truckersmp-linux-mods.json").is_file());

        let rows = list(&mods, Some("1.53.3.5"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "My Mod");
        assert_eq!(rows[0].file_count, 1);
        assert_eq!(rows[0].compatible, Some(true));
        assert_eq!(rows[0].missing, 0);

        let removed = uninstall(&mods, &rows[0].id, false).expect("uninstall");
        assert_eq!(removed.removed, 1);
        assert!(!mods.join("My Mod.scs").exists());
        assert!(list(&mods, Some("1.53.3.5")).is_empty());
    }

    #[test]
    fn an_update_replaces_the_same_package() {
        let temp = TempDir::new("update");
        let mods = temp.path().join("mod");
        let first = temp.path().join("My Mod.scs");
        write_scs(&first, "My Mod", "1.0", b"one");
        install(&first, &mods, |_| {}).expect("install first");

        let second = temp.path().join("My Mod.scs");
        write_scs(&second, "My Mod", "2.0", b"two");
        let outcome = install(&second, &mods, |_| {}).expect("install second");
        assert!(outcome.replaced);
        assert_eq!(outcome.package.version, "2.0");

        let rows = list(&mods, Some("1.53.3.5"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].version, "2.0");
        assert_eq!(
            fs::read(mods.join("My Mod.scs")).unwrap(),
            fs::read(&second).unwrap()
        );
    }

    #[test]
    fn removes_stale_staging_directories_before_installing() {
        let temp = TempDir::new("stale-staging");
        let mods = temp.path().join("mod");
        let stale = mods.join(".truckersmp-linux-staging-999-1");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("leftover.scs"), b"partial").unwrap();

        let package = temp.path().join("My Mod.scs");
        write_scs(&package, "My Mod", "1.0", b"one");
        install(&package, &mods, |_| {}).expect("install");

        assert!(!stale.exists());
        assert!(mods.join("My Mod.scs").is_file());
    }

    #[test]
    fn refuses_to_overwrite_an_unmanaged_file() {
        let temp = TempDir::new("collision");
        let mods = temp.path().join("mod");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("My Mod.scs"), b"user file").unwrap();

        let package = temp.path().join("My Mod.scs");
        write_scs(&package, "My Mod", "1.0", b"one");
        let error = install(&package, &mods, |_| {}).expect_err("must refuse");
        assert!(format!("{error:#}").contains("not managed"));
        assert_eq!(fs::read(mods.join("My Mod.scs")).unwrap(), b"user file");
    }

    #[test]
    fn refuses_to_remove_modified_files_without_force() {
        let temp = TempDir::new("modified");
        let mods = temp.path().join("mod");
        let package = temp.path().join("My Mod.scs");
        write_scs(&package, "My Mod", "1.0", b"one");
        install(&package, &mods, |_| {}).expect("install");

        fs::write(mods.join("My Mod.scs"), b"edited").unwrap();
        let rows = list(&mods, None);
        assert_eq!(rows[0].modified, 1);
        assert!(uninstall(&mods, &rows[0].id, false).is_err());
        assert!(mods.join("My Mod.scs").exists());

        uninstall(&mods, &rows[0].id, true).expect("forced uninstall");
        assert!(!mods.join("My Mod.scs").exists());
    }

    #[test]
    fn archives_files_that_an_update_drops() {
        let temp = TempDir::new("archive");
        let mods = temp.path().join("mod");
        let pack = temp.path().join("pack.zip");
        write_zip(&pack, &[("one.scs", b"data"), ("two.scs", b"data")]);
        install(&pack, &mods, |_| {}).expect("install pack");
        assert!(mods.join("one.scs").is_file());
        assert!(mods.join("two.scs").is_file());

        let second = temp.path().join("pack.zip");
        write_zip(&second, &[("one.scs", b"new data")]);
        let outcome = install(&second, &mods, |_| {}).expect("install second");
        assert_eq!(outcome.archived, 1);
        assert!(!mods.join("two.scs").exists());
        let obsolete = mods.join(".truckersmp-linux-mods-obsolete");
        assert!(obsolete.is_dir());
    }
}
