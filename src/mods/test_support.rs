//! Shared fixtures for the game-mod tests.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "truckersmp-mods-test-{}-{tag}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write fixture");
}

pub(crate) fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    write_bytes(path, &zip_bytes(entries));
}

pub(crate) fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buffer);
        for (name, bytes) in entries {
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            writer.start_file(*name, options).expect("start zip entry");
            writer.write_all(bytes).expect("write zip entry");
        }
        writer.finish().expect("finish zip fixture");
    }
    buffer.into_inner()
}

pub(crate) fn write_scs(path: &Path, title: &str, version: &str, payload: &[u8]) {
    let file = fs::File::create(path).expect("create scs");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("manifest.sii", options).unwrap();
    write!(
        writer,
        "SiiNunit\n{{\n    mod_package : .test.package {{\n        display_name: \"{title}\"\n        package_version: \"{version}\"\n        author: \"Tester\"\n        compatible_versions[]: \"1.53.*\"\n    }}\n}}\n"
    )
    .unwrap();
    writer.start_file("def/data.sii", options).unwrap();
    writer.write_all(payload).unwrap();
    writer.finish().unwrap();
}

pub(crate) fn write_7z(path: &Path, entries: &[(&str, &[u8])]) {
    let mut writer = sevenz_rust2::ArchiveWriter::create(path).expect("create 7z fixture");
    for (name, bytes) in entries {
        writer
            .push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(*bytes))
            .expect("write 7z entry");
    }
    writer.finish().expect("finish 7z fixture");
}
