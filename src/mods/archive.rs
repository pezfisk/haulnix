//! Package format detection, inspection and safe extraction.
//!
//! A mod package is either a single `.scs` file, a ZIP archive or a 7z archive.
//! Inspection only looks at the archive's declared metadata; extraction writes
//! only validated, flattened `.scs` files directly below the staging directory
//! and enforces the limits while streaming, so an archive cannot escape the
//! staging directory or exhaust the disk through a lying header.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use sevenz_rust2::{ArchiveReader, EntryDecision, Password};
use zip::ZipArchive;

use crate::mods::sii::{self, ManifestSii};

/// Maximum total uncompressed size of the `.scs` files installed from one
/// archive (8 GiB).
pub const MAX_ARCHIVE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Maximum uncompressed size of a single installed `.scs` file (4 GiB).
pub const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Maximum number of entries an archive may declare (20,000).
pub const MAX_ENTRIES: usize = 20_000;
/// Maximum size of a `manifest.sii` read for metadata (1 MiB).
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Maximum combined size of a split 7z archive joined for inspection (16 GiB).
pub const MAX_MULTIVOLUME_BYTES: u64 = 16 * 1024 * 1024 * 1024;

const SEVEN_Z_MAGIC: [u8; 6] = [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];

/// The kind of package file the user selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageFormat {
    /// A single `.scs` package. A `.scs` file is always treated as one package,
    /// even when it happens to be a ZIP internally (its manifest is still read).
    Scs,
    /// A ZIP archive containing one or more `.scs` files.
    Zip,
    /// A 7z archive containing one or more `.scs` files.
    SevenZ,
}

/// One `.scs` file that would be installed from an archive.
#[derive(Clone, Debug)]
pub struct ArchiveFile {
    /// Validated, flattened file name (ends in `.scs`, case-insensitive).
    pub name: String,
    /// Declared uncompressed size in bytes.
    pub size: u64,
}

/// The result of inspecting a package before installation.
#[derive(Clone, Debug)]
pub struct Inspection {
    pub format: PackageFormat,
    pub files: Vec<ArchiveFile>,
    pub info: ManifestSii,
}

/// Detect the package format of `path`.
///
/// A `.scs` extension wins over the magic bytes: the selected file is a single
/// package even when it is internally a ZIP. ZIP and 7z magic bytes (or their
/// extensions) select a pack archive.
pub fn detect_format(path: &Path) -> Result<PackageFormat> {
    let extension = path.extension().and_then(|extension| extension.to_str());

    if extension.is_some_and(|extension| extension.eq_ignore_ascii_case("scs")) {
        return Ok(PackageFormat::Scs);
    }

    let magic = read_magic(path)?;
    if is_zip_magic(&magic) {
        return Ok(PackageFormat::Zip);
    }
    if magic.starts_with(&SEVEN_Z_MAGIC) {
        return Ok(PackageFormat::SevenZ);
    }
    if extension.is_some_and(|extension| extension.eq_ignore_ascii_case("zip")) {
        return Ok(PackageFormat::Zip);
    }
    if extension.is_some_and(|extension| extension.eq_ignore_ascii_case("7z")) {
        return Ok(PackageFormat::SevenZ);
    }

    bail!(
        "unsupported mod package format for `{}`: expected a .scs package, a .zip archive or a .7z archive",
        path.display()
    )
}

/// Return a path to one readable archive, joining split 7z volumes
/// (`.7z.001`, `.7z.002`, …) into `staging` when necessary.
///
/// The joined file is removed by the caller's staging directory cleanup. A
/// single-volume package is returned unchanged.
pub fn materialize(path: &Path, staging: &Path) -> Result<PathBuf> {
    let volumes = volume_paths(path)?;
    if volumes.len() <= 1 {
        return Ok(path.to_path_buf());
    }

    fs::create_dir_all(staging)
        .with_context(|| format!("cannot create staging directory `{}`", staging.display()))?;
    let joined = staging.join(".joined-7z-archive");
    let mut output =
        File::create(&joined).with_context(|| format!("cannot create `{}`", joined.display()))?;
    let mut total = 0u64;

    for volume in &volumes {
        let metadata = fs::metadata(volume)
            .with_context(|| format!("cannot read split volume `{}`", volume.display()))?;
        total = total
            .checked_add(metadata.len())
            .ok_or_else(|| anyhow!("the split archive size overflows"))?;
        if total > MAX_MULTIVOLUME_BYTES {
            bail!("the split archive is larger than the {MAX_MULTIVOLUME_BYTES} byte limit");
        }
        let mut input = File::open(volume)
            .with_context(|| format!("cannot open split volume `{}`", volume.display()))?;
        io::copy(&mut input, &mut output)
            .with_context(|| format!("cannot join split volume `{}`", volume.display()))?;
    }
    output
        .flush()
        .with_context(|| format!("cannot write `{}`", joined.display()))?;
    output
        .sync_all()
        .with_context(|| format!("cannot flush `{}`", joined.display()))?;
    Ok(joined)
}

/// List the contiguous numbered parts of a split 7z archive.
fn volume_paths(path: &Path) -> Result<Vec<PathBuf>> {
    let extension = path.extension().and_then(|extension| extension.to_str());
    if !extension.is_some_and(|extension| extension.eq_ignore_ascii_case("001")) {
        return Ok(vec![path.to_path_buf()]);
    }
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return Ok(vec![path.to_path_buf()]);
    };
    if !stem.to_ascii_lowercase().ends_with(".7z") {
        return Ok(vec![path.to_path_buf()]);
    }
    let Some(parent) = path.parent() else {
        return Ok(vec![path.to_path_buf()]);
    };
    let prefix = format!("{stem}.");

    let mut numbered: Vec<(u32, PathBuf)> = fs::read_dir(parent)
        .with_context(|| format!("cannot read {}", parent.display()))?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_file() {
                return None;
            }
            let name = path.file_name()?.to_str()?;
            let number = name.strip_prefix(&prefix)?.parse::<u32>().ok()?;
            Some((number, path))
        })
        .collect();
    if numbered.len() <= 1 {
        return Ok(vec![path.to_path_buf()]);
    }
    numbered.sort_by_key(|(number, _)| *number);
    for (index, (number, _)) in numbered.iter().enumerate() {
        let expected = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if *number != expected {
            bail!(
                "the split archive is missing part {:03} (found part {number:03})",
                expected
            );
        }
    }
    Ok(numbered.into_iter().map(|(_, path)| path).collect())
}

/// Inspect a package, returning its format, installable `.scs` files and the
/// metadata from the first usable `manifest.sii`.
///
/// Split 7z volumes must be passed through [`materialize`] first.
pub fn inspect(path: &Path) -> Result<Inspection> {
    match detect_format(path)? {
        PackageFormat::Scs => inspect_scs(path),
        PackageFormat::Zip => inspect_zip(path),
        PackageFormat::SevenZ => inspect_sevenz(path),
    }
}

/// Extract every installable `.scs` file from a package into `staging`.
///
/// Files are written through a `.part` sibling and renamed into place. Returns
/// the final paths of the extracted files. The progress callback receives a
/// value in `0..=1`; it is called with `0.0` before any work and `1.0` after a
/// successful extraction.
pub fn extract_scs<F: FnMut(f32)>(
    path: &Path,
    format: PackageFormat,
    staging: &Path,
    mut progress: F,
) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(staging)
        .with_context(|| format!("cannot create staging directory `{}`", staging.display()))?;

    emit_progress(&mut progress, 0.0);

    let extracted = match format {
        PackageFormat::Scs => extract_single_scs(path, staging)?,
        PackageFormat::Zip => extract_zip(path, staging, &mut progress)?,
        PackageFormat::SevenZ => extract_sevenz(path, staging, &mut progress)?,
    };

    emit_progress(&mut progress, 1.0);
    Ok(extracted)
}

fn inspect_scs(path: &Path) -> Result<Inspection> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("cannot read the package `{}`", path.display()))?;
    if !metadata.is_file() {
        bail!("`{}` is not a regular file", path.display());
    }

    let raw_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("`{}` does not have a valid UTF-8 file name", path.display()))?;
    let name = safe_file_name(raw_name)
        .with_context(|| format!("`{}` does not have a safe file name", path.display()))?;
    check_entry_size(metadata.len())?;

    let magic = read_magic(path)?;
    let info = if is_zip_magic(&magic) {
        read_manifest_from_zip(path)?
    } else {
        ManifestSii::default()
    };

    Ok(Inspection {
        format: PackageFormat::Scs,
        files: vec![ArchiveFile {
            name,
            size: metadata.len(),
        }],
        info,
    })
}

fn read_manifest_from_zip(path: &Path) -> Result<ManifestSii> {
    let file = File::open(path)
        .with_context(|| format!("cannot open the package `{}`", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("cannot read the ZIP directory of `{}`", path.display()))?;
    if archive.len() > MAX_ENTRIES {
        // A `.scs` is installed as one file; metadata is optional. Do not walk
        // an implausibly large central directory just to find a manifest.
        return Ok(ManifestSii::default());
    }

    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .with_context(|| format!("cannot read entry {index} of `{}`", path.display()))?;
        if entry.is_dir() {
            continue;
        }

        let raw_name = entry
            .name()
            .with_context(|| format!("entry {index} of `{}` has an invalid name", path.display()))?
            .into_owned();
        let base_name = raw_name.rsplit('/').next().unwrap_or(raw_name.as_str());
        if !is_manifest_name(base_name) || entry.size() > MAX_MANIFEST_BYTES {
            continue;
        }
        if entry.is_symlink() {
            bail!(
                "`manifest.sii` in `{}` is a symbolic link, which is not supported",
                path.display()
            );
        }
        if entry.encrypted() {
            bail!("`manifest.sii` in `{}` is encrypted", path.display());
        }

        return Ok(match read_manifest_bytes(entry)? {
            Some(bytes) => sii::parse(&String::from_utf8_lossy(&bytes)),
            None => ManifestSii::default(),
        });
    }

    Ok(ManifestSii::default())
}

fn inspect_zip(path: &Path) -> Result<Inspection> {
    let file = File::open(path)
        .with_context(|| format!("cannot open the archive `{}`", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("cannot read the ZIP archive `{}`", path.display()))?;

    check_entry_count(archive.len())?;

    let mut included = Included::new();
    let mut info: Option<ManifestSii> = None;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("cannot read entry {index} of `{}`", path.display()))?;
        if entry.is_dir() {
            continue;
        }

        let raw_name = entry
            .name()
            .with_context(|| format!("entry {index} of `{}` has an invalid name", path.display()))?
            .into_owned();
        if entry.is_symlink() {
            bail!("archive entry `{raw_name}` is a symbolic link, which is not supported");
        }

        let name = safe_file_name(&raw_name)
            .with_context(|| format!("unsafe archive entry `{raw_name}`"))?;
        let size = entry.size();

        if is_manifest_name(&name) && info.is_none() && size <= MAX_MANIFEST_BYTES {
            if entry.encrypted() {
                bail!("`manifest.sii` in `{}` is encrypted", path.display());
            }
            if let Some(bytes) = read_manifest_bytes(&mut entry)? {
                info = Some(sii::parse(&String::from_utf8_lossy(&bytes)));
            }
        }

        included.add(&raw_name, size)?;
    }

    finish_inspection(PackageFormat::Zip, included, info)
}

fn inspect_sevenz(path: &Path) -> Result<Inspection> {
    let mut reader = ArchiveReader::open(path, Password::empty())
        .with_context(|| format!("cannot read the 7z archive `{}`", path.display()))?;

    // `sevenz-rust2` does not expose a Unix mode for archive entries, so
    // symlinks cannot be detected explicitly here. Names are validated and
    // extraction only ever creates regular files below the staging directory.
    check_entry_count(reader.archive().files.len())?;
    let entries: Vec<(String, u64, bool)> = reader
        .archive()
        .files
        .iter()
        .map(|entry| {
            (
                entry.name.clone(),
                entry.size,
                entry.is_directory || entry.is_anti_item,
            )
        })
        .collect();

    let mut included = Included::new();
    let mut manifest_name: Option<String> = None;

    for (name, size, skipped) in &entries {
        if *skipped {
            continue;
        }
        let flat =
            safe_file_name(name).with_context(|| format!("unsafe archive entry `{name}`"))?;
        if manifest_name.is_none() && is_manifest_name(&flat) && *size <= MAX_MANIFEST_BYTES {
            manifest_name = Some(name.clone());
        }
        included.add(name, *size)?;
    }

    let info = match manifest_name {
        Some(name) => read_manifest_from_sevenz(&mut reader, &name)?,
        None => ManifestSii::default(),
    };

    finish_inspection(PackageFormat::SevenZ, included, Some(info))
}

fn read_manifest_from_sevenz(
    reader: &mut ArchiveReader<File>,
    wanted: &str,
) -> Result<ManifestSii> {
    let mut info = ManifestSii::default();
    let mut captured = false;
    let mut read_error: Option<anyhow::Error> = None;

    let result = reader.for_each_entries_with_decision(|entry, data| {
        if captured || entry.is_directory || entry.is_anti_item {
            return Ok(EntryDecision::Continue);
        }
        if entry.name != wanted || entry.size > MAX_MANIFEST_BYTES {
            return Ok(EntryDecision::Continue);
        }

        captured = true;
        match read_manifest_bytes(data) {
            Ok(Some(bytes)) => {
                info = sii::parse(&String::from_utf8_lossy(&bytes));
                Ok(EntryDecision::Stop)
            }
            Ok(None) => Ok(EntryDecision::Stop),
            Err(error) => {
                read_error = Some(error);
                Ok(EntryDecision::Stop)
            }
        }
    });

    if let Some(error) = read_error {
        return Err(error);
    }
    result.with_context(|| "cannot read the 7z archive while looking for manifest.sii")?;
    Ok(info)
}

fn extract_single_scs(path: &Path, staging: &Path) -> Result<Vec<PathBuf>> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("cannot read the package `{}`", path.display()))?;
    if !metadata.is_file() {
        bail!("`{}` is not a regular file", path.display());
    }

    let raw_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("`{}` does not have a valid UTF-8 file name", path.display()))?;
    let name = safe_file_name(raw_name)
        .with_context(|| format!("`{}` does not have a safe file name", path.display()))?;
    check_entry_size(metadata.len())?;

    let mut source = File::open(path)
        .with_context(|| format!("cannot open the package `{}`", path.display()))?;
    let mut total_written = 0;
    let target = write_stream_to_staging(
        &mut source,
        staging,
        &name,
        metadata.len(),
        &mut total_written,
    )?;
    Ok(vec![target])
}

fn extract_zip<F: FnMut(f32)>(
    path: &Path,
    staging: &Path,
    progress: &mut F,
) -> Result<Vec<PathBuf>> {
    let file = File::open(path)
        .with_context(|| format!("cannot open the archive `{}`", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("cannot read the ZIP archive `{}`", path.display()))?;

    check_entry_count(archive.len())?;

    struct Planned {
        index: usize,
        name: String,
        size: u64,
    }

    let mut included = Included::new();
    let mut plan: Vec<Planned> = Vec::new();

    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .with_context(|| format!("cannot read entry {index} of `{}`", path.display()))?;
        if entry.is_dir() {
            continue;
        }

        let raw_name = entry
            .name()
            .with_context(|| format!("entry {index} of `{}` has an invalid name", path.display()))?
            .into_owned();
        if entry.is_symlink() {
            bail!("archive entry `{raw_name}` is a symbolic link, which is not supported");
        }

        let size = entry.size();
        if let Some(name) = included.add(&raw_name, size)? {
            plan.push(Planned { index, name, size });
        }
    }

    if plan.is_empty() {
        bail!("the archive does not contain any .scs files");
    }

    let mut created: Vec<PathBuf> = Vec::new();
    let mut total_written = 0u64;
    let entry_count = plan.len();

    for (position, item) in plan.iter().enumerate() {
        let mut entry = archive
            .by_index(item.index)
            .with_context(|| format!("cannot read entry {} of `{}`", item.index, path.display()))?;
        if entry.encrypted() {
            cleanup(&created);
            bail!("archive entry `{}` is encrypted", item.name);
        }

        match write_stream_to_staging(
            &mut entry,
            staging,
            &item.name,
            item.size,
            &mut total_written,
        ) {
            Ok(target) => created.push(target),
            Err(error) => {
                cleanup(&created);
                return Err(error);
            }
        }

        let fraction = (position + 1) as f32 / entry_count as f32;
        emit_progress(progress, fraction);
    }

    Ok(created)
}

fn extract_sevenz<F: FnMut(f32)>(
    path: &Path,
    staging: &Path,
    progress: &mut F,
) -> Result<Vec<PathBuf>> {
    let mut reader = ArchiveReader::open(path, Password::empty())
        .with_context(|| format!("cannot read the 7z archive `{}`", path.display()))?;

    let total_entries = reader.archive().files.len();
    check_entry_count(total_entries)?;

    let mut included = Included::new();
    let mut created: Vec<PathBuf> = Vec::new();
    let mut total_written = 0u64;
    let mut processed = 0usize;
    let mut failure: Option<anyhow::Error> = None;

    let iteration = reader.for_each_entries_with_decision(|entry, data| {
        processed += 1;

        let outcome: Result<EntryDecision> = (|| {
            if entry.is_directory || entry.is_anti_item {
                return Ok(EntryDecision::Continue);
            }

            if let Some(name) = included.add(&entry.name, entry.size)? {
                let target =
                    write_stream_to_staging(data, staging, &name, entry.size, &mut total_written)?;
                created.push(target);
            }

            Ok(EntryDecision::Continue)
        })();

        emit_progress(progress, processed as f32 / total_entries.max(1) as f32);

        match outcome {
            Ok(decision) => Ok(decision),
            Err(error) => {
                failure = Some(error);
                Ok(EntryDecision::Stop)
            }
        }
    });

    if let Some(error) = failure {
        cleanup(&created);
        return Err(error);
    }
    if let Err(error) = iteration {
        cleanup(&created);
        return Err(error).with_context(|| format!("cannot read 7z archive `{}`", path.display()));
    }
    if included.files.is_empty() {
        cleanup(&created);
        bail!("the archive does not contain any .scs files");
    }

    Ok(created)
}

fn finish_inspection(
    format: PackageFormat,
    included: Included,
    info: Option<ManifestSii>,
) -> Result<Inspection> {
    if included.files.is_empty() {
        bail!("the archive does not contain any .scs files");
    }

    Ok(Inspection {
        format,
        files: included.files,
        info: info.unwrap_or_default(),
    })
}

/// Collector for installable `.scs` entries that enforces name uniqueness and
/// the size limits.
struct Included {
    files: Vec<ArchiveFile>,
    seen: HashSet<String>,
    total: u64,
}

impl Included {
    fn new() -> Self {
        Self {
            files: Vec::new(),
            seen: HashSet::new(),
            total: 0,
        }
    }

    /// Validate an entry, remember it when it is a `.scs` file and return its
    /// flattened name in that case.
    fn add(&mut self, raw_name: &str, size: u64) -> Result<Option<String>> {
        let name = safe_file_name(raw_name)?;
        if !is_scs_name(&name) {
            return Ok(None);
        }

        check_entry_size(size)?;

        let total = self
            .total
            .checked_add(size)
            .ok_or_else(|| anyhow!("the archive's declared size overflows"))?;
        if total > MAX_ARCHIVE_BYTES {
            bail!(
                "the .scs files in the archive expand to {total} bytes, exceeding the {MAX_ARCHIVE_BYTES} byte limit"
            );
        }
        if !self.seen.insert(name.clone()) {
            bail!("the archive contains more than one entry named `{name}`");
        }

        self.total = total;
        self.files.push(ArchiveFile {
            name: name.clone(),
            size,
        });
        Ok(Some(name))
    }
}

fn check_entry_count(count: usize) -> Result<()> {
    if count > MAX_ENTRIES {
        bail!("the archive declares {count} entries, exceeding the {MAX_ENTRIES} entry limit");
    }
    Ok(())
}

fn check_entry_size(size: u64) -> Result<()> {
    if size > MAX_ENTRY_BYTES {
        bail!(
            "archive entry declares {size} bytes, exceeding the {MAX_ENTRY_BYTES} byte per-file limit"
        );
    }
    Ok(())
}

/// Validate an archive entry name and return its flattened final component.
///
/// Backslashes are rejected outright (rather than normalised) so that a
/// Windows-style traversal such as `C:\evil.scs` never reaches the file
/// system. Only normal, non-empty components are accepted.
fn safe_file_name(raw_name: &str) -> Result<String> {
    if raw_name.is_empty() {
        bail!("archive entry has an empty name");
    }
    if raw_name.contains('\\') {
        bail!("archive entry `{raw_name}` contains a backslash");
    }
    if raw_name.contains('\0') {
        bail!("archive entry `{raw_name}` contains a NUL byte");
    }
    if raw_name.starts_with('/') {
        bail!("archive entry `{raw_name}` is an absolute path");
    }

    let mut final_component: Option<&str> = None;
    for component in raw_name.split('/') {
        if component.is_empty() {
            bail!("archive entry `{raw_name}` contains an empty path component");
        }
        if component == "." || component == ".." {
            bail!("archive entry `{raw_name}` contains a `{component}` path component");
        }
        if component.contains(':') {
            bail!("archive entry `{raw_name}` contains a Windows drive prefix");
        }
        if component.chars().any(char::is_control) {
            bail!("archive entry `{raw_name}` contains a control character");
        }
        final_component = Some(component);
    }

    let Some(name) = final_component else {
        bail!("archive entry has an empty name");
    };
    Ok(name.to_string())
}

fn is_scs_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".scs")
}

fn is_manifest_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("manifest.sii")
}

fn is_zip_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes,
        [b'P', b'K', 0x03, 0x04, ..] | [b'P', b'K', 0x05, 0x06, ..] | [b'P', b'K', 0x07, 0x08, ..]
    )
}

fn read_magic(path: &Path) -> Result<Vec<u8>> {
    let mut file = File::open(path).with_context(|| format!("cannot open `{}`", path.display()))?;
    let mut buffer = [0u8; 8];
    let mut filled = 0;

    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read `{}`", path.display()));
            }
        }
    }

    Ok(buffer[..filled].to_vec())
}

/// Read a manifest, refusing anything larger than [`MAX_MANIFEST_BYTES`].
fn read_manifest_bytes<R: Read>(reader: R) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("cannot read manifest.sii")?;

    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

fn write_stream_to_staging<R: Read + ?Sized>(
    data: &mut R,
    staging: &Path,
    name: &str,
    declared_size: u64,
    total_written: &mut u64,
) -> Result<PathBuf> {
    let part_path = staging.join(format!("{name}.part"));
    let target_path = staging.join(name);

    let result = (|| -> Result<()> {
        let mut file = File::create(&part_path)
            .with_context(|| format!("cannot create `{}`", part_path.display()))?;
        copy_limited(data, &mut file, declared_size, total_written)?;
        file.flush()
            .with_context(|| format!("cannot write `{}`", part_path.display()))?;
        drop(file);
        fs::rename(&part_path, &target_path).with_context(|| {
            format!(
                "cannot move `{}` to `{}`",
                part_path.display(),
                target_path.display()
            )
        })?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    result?;

    Ok(target_path)
}

fn copy_limited<R: Read + ?Sized, W: Write + ?Sized>(
    reader: &mut R,
    writer: &mut W,
    declared_size: u64,
    total_written: &mut u64,
) -> Result<u64> {
    let mut written = 0u64;
    let mut buffer = [0u8; 64 * 1024];

    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error).context("cannot read archive entry"),
        };

        written = written
            .checked_add(read as u64)
            .ok_or_else(|| anyhow!("archive entry size overflows"))?;
        if written > declared_size {
            bail!("archive entry is larger than its declared size of {declared_size} bytes");
        }
        if written > MAX_ENTRY_BYTES {
            bail!("archive entry exceeds the {MAX_ENTRY_BYTES} byte per-file limit");
        }

        let new_total = total_written
            .checked_add(read as u64)
            .ok_or_else(|| anyhow!("archive's extracted size overflows"))?;
        if new_total > MAX_ARCHIVE_BYTES {
            bail!("the archive expands beyond the {MAX_ARCHIVE_BYTES} byte limit");
        }

        writer
            .write_all(&buffer[..read])
            .context("cannot write extracted archive entry")?;
        *total_written = new_total;
    }

    Ok(written)
}

fn emit_progress<F: FnMut(f32)>(progress: &mut F, value: f32) {
    progress(value.clamp(0.0, 1.0));
}

fn cleanup(paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::test_support::{TempDir, write_7z, write_bytes, write_zip, zip_bytes};

    const MANIFEST: &str = r#"
SiiNunit
{
    mod_package : .test.package {
        display_name: "Test Mod"
        package_version: "2.1"
        author: "Tester"
        compatible_versions[]: "1.53.*"
    }
}
"#;

    #[test]
    fn detects_package_formats() {
        let temp = TempDir::new("detect");

        let scs = temp.join("plain.scs");
        write_bytes(&scs, b"not an archive");
        assert_eq!(detect_format(&scs).unwrap(), PackageFormat::Scs);

        let zip = temp.join("pack.zip");
        write_bytes(&zip, &zip_bytes(&[("a.scs", b"data")]));
        assert_eq!(detect_format(&zip).unwrap(), PackageFormat::Zip);

        let sniffed_zip = temp.join("pack.bin");
        write_bytes(&sniffed_zip, &zip_bytes(&[("a.scs", b"data")]));
        assert_eq!(detect_format(&sniffed_zip).unwrap(), PackageFormat::Zip);

        let seven_z = temp.join("pack.7z");
        write_bytes(&seven_z, &SEVEN_Z_MAGIC);
        assert_eq!(detect_format(&seven_z).unwrap(), PackageFormat::SevenZ);

        let seven_z_named_scs = temp.join("pack.scs");
        write_bytes(&seven_z_named_scs, &SEVEN_Z_MAGIC);
        assert_eq!(
            detect_format(&seven_z_named_scs).unwrap(),
            PackageFormat::Scs
        );

        let unknown = temp.join("notes.txt");
        write_bytes(&unknown, b"hello");
        assert!(detect_format(&unknown).is_err());
    }

    #[test]
    fn inspects_and_extracts_a_plain_scs() {
        let temp = TempDir::new("plain");
        let package = temp.join("My Mod.scs");
        write_bytes(&package, b"scs contents");

        let inspection = inspect(&package).expect("inspect plain scs");
        assert_eq!(inspection.format, PackageFormat::Scs);
        assert_eq!(inspection.files.len(), 1);
        assert_eq!(inspection.files[0].name, "My Mod.scs");
        assert_eq!(inspection.files[0].size, 12);
        assert_eq!(inspection.info, ManifestSii::default());

        let staging = temp.join("staging");
        let mut progress = Vec::new();
        let extracted = extract_scs(&package, PackageFormat::Scs, &staging, |value| {
            progress.push(value)
        })
        .expect("extract plain scs");

        assert_eq!(extracted, vec![staging.join("My Mod.scs")]);
        assert_eq!(fs::read(&extracted[0]).unwrap(), b"scs contents");
        assert_eq!(progress.first().copied(), Some(0.0));
        assert_eq!(progress.last().copied(), Some(1.0));
        assert!(progress.iter().all(|value| (0.0..=1.0).contains(value)));
    }

    #[test]
    fn inspects_a_zip_backed_scs_manifest() {
        let temp = TempDir::new("scs-zip");
        let package = temp.join("pack.scs");
        write_bytes(
            &package,
            &zip_bytes(&[
                ("manifest.sii", MANIFEST.as_bytes()),
                ("data.scs", b"inner"),
            ]),
        );

        let inspection = inspect(&package).expect("inspect zip-backed scs");
        assert_eq!(inspection.format, PackageFormat::Scs);
        assert_eq!(inspection.files.len(), 1);
        assert_eq!(inspection.files[0].name, "pack.scs");
        assert!(inspection.files[0].size > 0);
        assert_eq!(inspection.info.title.as_deref(), Some("Test Mod"));
        assert_eq!(inspection.info.author.as_deref(), Some("Tester"));

        let staging = temp.join("staging");
        let extracted = extract_scs(&package, PackageFormat::Scs, &staging, |_| {})
            .expect("extract zip-backed scs");
        assert_eq!(extracted, vec![staging.join("pack.scs")]);
        assert_eq!(
            fs::read(&extracted[0]).unwrap(),
            fs::read(&package).unwrap()
        );
    }

    #[test]
    fn inspects_and_extracts_a_zip_pack() {
        let temp = TempDir::new("zip-pack");
        let package = temp.join("pack.zip");
        write_zip(
            &package,
            &[
                ("manifest.sii", MANIFEST.as_bytes()),
                ("mod/alpha.scs", b"alpha"),
                ("nested/beta.scs", b"beta"),
                ("readme.txt", b"ignore me"),
            ],
        );

        let inspection = inspect(&package).expect("inspect zip");
        assert_eq!(inspection.format, PackageFormat::Zip);
        let mut names: Vec<&str> = inspection
            .files
            .iter()
            .map(|file| file.name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, vec!["alpha.scs", "beta.scs"]);
        assert_eq!(inspection.info.title.as_deref(), Some("Test Mod"));
        assert_eq!(inspection.info.version.as_deref(), Some("2.1"));
        assert_eq!(inspection.info.compatible_versions, vec!["1.53.*"]);

        let staging = temp.join("staging");
        let mut progress = Vec::new();
        let mut extracted = extract_scs(&package, PackageFormat::Zip, &staging, |value| {
            progress.push(value)
        })
        .expect("extract zip");

        extracted.sort();
        assert_eq!(
            extracted,
            vec![staging.join("alpha.scs"), staging.join("beta.scs")]
        );
        assert_eq!(fs::read(staging.join("alpha.scs")).unwrap(), b"alpha");
        assert_eq!(fs::read(staging.join("beta.scs")).unwrap(), b"beta");
        assert_eq!(progress.first().copied(), Some(0.0));
        assert_eq!(progress.last().copied(), Some(1.0));
        assert!(progress.iter().all(|value| (0.0..=1.0).contains(value)));
    }

    #[test]
    fn rejects_duplicate_flattened_names() {
        let temp = TempDir::new("duplicate");
        let package = temp.join("duplicate.zip");
        write_zip(
            &package,
            &[("first/mod.scs", b"one"), ("second/mod.scs", b"two")],
        );

        let error = inspect(&package).expect_err("duplicates must be rejected");
        assert!(
            error.to_string().contains("more than one entry"),
            "unexpected error: {error}"
        );

        let staging = temp.join("staging");
        assert!(
            extract_scs(&package, PackageFormat::Zip, &staging, |_| {}).is_err(),
            "extraction must reject duplicates"
        );
        assert!(!staging.join("mod.scs").exists());
    }

    #[test]
    fn rejects_unsafe_entry_names() {
        let unsafe_names = [
            "../escape.scs",
            "/abs.scs",
            "C:\\evil.scs",
            "dir\\evil.scs",
            "a/./b.scs",
            "a/../b.scs",
            "a//b.scs",
        ];

        for (index, name) in unsafe_names.iter().enumerate() {
            let temp = TempDir::new(&format!("unsafe-{index}"));
            let package = temp.join("unsafe.zip");
            write_zip(&package, &[(name, b"data")]);

            let error = inspect(&package).expect_err("unsafe names must be rejected");
            assert!(
                error.to_string().contains("archive entry"),
                "unexpected error for `{name}`: {error}"
            );
        }
    }

    #[test]
    fn rejects_archive_without_scs_files() {
        let temp = TempDir::new("no-scs");
        let package = temp.join("empty.zip");
        write_zip(
            &package,
            &[("manifest.sii", MANIFEST.as_bytes()), ("readme.txt", b"hi")],
        );

        let error = inspect(&package).expect_err("no .scs entries");
        assert!(
            error
                .to_string()
                .contains("does not contain any .scs files"),
            "unexpected error: {error}"
        );

        let staging = temp.join("staging");
        assert!(extract_scs(&package, PackageFormat::Zip, &staging, |_| {}).is_err());
        assert!(!staging.join("manifest.sii").exists());
    }

    #[test]
    fn enforces_internal_limits() {
        assert!(check_entry_count(MAX_ENTRIES).is_ok());
        assert!(check_entry_count(MAX_ENTRIES + 1).is_err());

        assert!(check_entry_size(MAX_ENTRY_BYTES).is_ok());
        assert!(check_entry_size(MAX_ENTRY_BYTES + 1).is_err());

        let mut included = Included::new();
        included
            .add("first.scs", MAX_ENTRY_BYTES)
            .expect("an entry at the per-file limit is allowed");
        included
            .add("second.scs", MAX_ENTRY_BYTES)
            .expect("entries at the total limit are allowed");
        assert!(included.add("third.scs", 1).is_err());

        let mut included = Included::new();
        assert!(included.add("huge.scs", MAX_ENTRY_BYTES + 1).is_err());
        assert!(included.add("file.txt", MAX_ENTRY_BYTES + 1).is_ok());
    }

    // A tiny real 7z archive containing a single `a.scs` file with the bytes
    // `hello scs`, created with libarchive's 7z writer.
    #[test]
    fn inspects_and_extracts_a_real_seven_z_archive() {
        let temp = TempDir::new("sevenz-real");
        let package = temp.join("pack.7z");
        write_7z(&package, &[("a.scs", b"hello scs")]);

        let inspection = inspect(&package).expect("inspect the 7z fixture");
        assert_eq!(inspection.format, PackageFormat::SevenZ);
        assert_eq!(inspection.files.len(), 1);
        assert_eq!(inspection.files[0].name, "a.scs");

        let staging = temp.join("staging");
        let extracted = extract_scs(&package, PackageFormat::SevenZ, &staging, |_| {})
            .expect("extract the 7z fixture");
        assert_eq!(extracted.len(), 1);
        assert_eq!(fs::read(&extracted[0]).unwrap(), b"hello scs");
    }

    #[test]
    fn joins_and_extracts_a_split_seven_z_archive() {
        let temp = TempDir::new("sevenz-split");
        let full = temp.join("full.7z");
        write_7z(&full, &[("a.scs", b"hello scs")]);
        let bytes = fs::read(&full).unwrap();
        let half = bytes.len() / 2;
        let first = temp.join("pack.7z.001");
        let second = temp.join("pack.7z.002");
        write_bytes(&first, &bytes[..half]);
        write_bytes(&second, &bytes[half..]);

        let staging = temp.join("staging");
        let joined = materialize(&first, &staging).expect("join the split fixture");
        assert_ne!(joined, first);

        let inspection = inspect(&joined).expect("inspect the joined fixture");
        assert_eq!(inspection.files.len(), 1);
        assert_eq!(inspection.files[0].name, "a.scs");

        let extracted = extract_scs(&joined, PackageFormat::SevenZ, &staging, |_| {})
            .expect("extract the joined fixture");
        assert_eq!(fs::read(&extracted[0]).unwrap(), b"hello scs");
    }

    #[test]
    fn joins_split_seven_z_volumes_before_inspection() {
        let temp = TempDir::new("volumes");
        write_bytes(&temp.join("pack.7z.001"), b"one");
        write_bytes(&temp.join("pack.7z.002"), b"two");
        write_bytes(&temp.join("pack.7z.003"), b"three");

        let staging = temp.join("staging");
        let joined = materialize(&temp.join("pack.7z.001"), &staging).expect("join");
        assert_eq!(fs::read(&joined).unwrap(), b"onetwothree");
    }

    #[test]
    fn a_single_volume_is_returned_unchanged() {
        let temp = TempDir::new("single-volume");
        let package = temp.join("pack.7z.001");
        write_bytes(&package, b"one");

        let staging = temp.join("staging");
        assert_eq!(
            materialize(&package, &staging).expect("single volume"),
            package
        );
    }

    #[test]
    fn rejects_a_split_archive_with_a_missing_part() {
        let temp = TempDir::new("volume-gap");
        write_bytes(&temp.join("pack.7z.001"), b"one");
        write_bytes(&temp.join("pack.7z.003"), b"three");

        let staging = temp.join("staging");
        let error = materialize(&temp.join("pack.7z.001"), &staging)
            .expect_err("missing part must be rejected");
        assert!(error.to_string().contains("missing part 002"));
    }

    #[test]
    fn rejects_a_truncated_seven_z_archive() {
        let temp = TempDir::new("sevenz");
        let package = temp.join("fake.7z");
        write_bytes(&package, &SEVEN_Z_MAGIC);

        assert_eq!(detect_format(&package).unwrap(), PackageFormat::SevenZ);
        assert!(inspect(&package).is_err());

        let staging = temp.join("staging");
        assert!(extract_scs(&package, PackageFormat::SevenZ, &staging, |_| {}).is_err());
    }
}
