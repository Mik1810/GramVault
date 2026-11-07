use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another process is already using this vault")]
    AlreadyRunning,
    #[error("could not acquire the vault writer lock")]
    Io(#[from] std::io::Error),
}

/// The open handle owns the OS lock. The file is never removed on drop.
pub struct WriterLock {
    _file: File,
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        // A concurrent Unix spawn may briefly inherit the descriptor before
        // exec closes CLOEXEC handles. Explicit unlock releases the parent's
        // flock even in that interval, after its SQLite owner has shut down.
        let _ = self._file.unlock();
    }
}

impl WriterLock {
    pub fn acquire(vault_root: &Path) -> Result<Self, LockError> {
        std::fs::create_dir_all(vault_root)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(vault_root.join("writer.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(LockError::AlreadyRunning),
            Err(TryLockError::Error(error)) => Err(LockError::Io(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_handle_is_required_and_drop_releases_without_removing_file() {
        let root = tempfile::tempdir().unwrap();
        let first = WriterLock::acquire(root.path()).unwrap();
        assert!(matches!(
            WriterLock::acquire(root.path()),
            Err(LockError::AlreadyRunning)
        ));
        drop(first);
        let second = WriterLock::acquire(root.path()).unwrap();
        assert!(root.path().join("writer.lock").is_file());
        drop(second);
    }
}
