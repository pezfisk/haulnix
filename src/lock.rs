//! Inter-process locking for actions that modify the installation.

use anyhow::{Context, Result, bail};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::Path;

const LOCK_FILE_NAME: &str = "launcher.lock";

/// An exclusive advisory lock on `<data_dir>/launcher.lock`.
///
/// The lock is held for as long as this value is alive; dropping it closes the
/// file, which releases the lock.
#[derive(Debug)]
pub struct ProcessLock {
    // Held open for the lifetime of the guard. Closing the descriptor is what
    // releases the flock, so the field is intentionally never read.
    _file: File,
}

impl ProcessLock {
    /// Tries to take the lock without blocking.
    pub fn acquire(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("could not create {}", data_dir.display()))?;
        let path = data_dir.join(LOCK_FILE_NAME);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("could not open the lock file {}", path.display()))?;

        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                bail!(
                    "another launcher or update instance is already running (lock file: {})",
                    path.display()
                );
            }
            return Err(error).with_context(|| format!("could not lock {}", path.display()));
        }

        // Best effort: record the owner so a stale lock file is diagnosable.
        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());

        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::ProcessLock;
    use std::fs;
    use std::path::PathBuf;

    fn test_directory(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "truckersmp-lock-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create test directory");
        root
    }

    #[test]
    fn second_acquire_fails_until_the_first_is_dropped() {
        let root = test_directory("contention");
        let first = ProcessLock::acquire(&root).expect("first acquire should succeed");
        assert_eq!(
            fs::read_to_string(root.join("launcher.lock"))
                .expect("read lock file")
                .trim(),
            std::process::id().to_string()
        );

        let error = ProcessLock::acquire(&root).expect_err("second acquire should fail");
        let message = format!("{error:#}");
        assert!(
            message.contains("already running"),
            "unexpected message: {message}"
        );
        assert!(
            message.contains("launcher.lock"),
            "message should name the lock file: {message}"
        );

        drop(first);
        let third = ProcessLock::acquire(&root).expect("acquire after drop should succeed");
        drop(third);

        let _ = fs::remove_dir_all(&root);
    }
}
