//! Work going on, noted in a file of the archive so that it goes on when the
//! archive is open again.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{self, Write},
    marker::PhantomData,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// One change at a time: some are made beside the commands.
static CHANGING: Mutex<()> = Mutex::new(());

pub(super) struct Notes<T> {
    pub(super) path: PathBuf,
    kind: PhantomData<fn() -> T>,
}

impl<T> Clone for Notes<T> {
    fn clone(&self) -> Self {
        Self::new(self.path.clone())
    }
}

impl<T> Notes<T> {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            kind: PhantomData,
        }
    }
}

impl<T: Serialize + DeserializeOwned> Notes<T> {
    /// None when it is not ours any more.
    pub(super) fn all(&self) -> io::Result<Vec<T>> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// On the disk before the name changes: it must outlive a power cut.
    pub(super) fn change(&self, change: impl FnOnce(&mut Vec<T>)) -> io::Result<()> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = self.all()?;
        change(&mut all);
        if all.is_empty() {
            return match fs::remove_file(&self.path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let folder = self.path.parent().unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(&serde_json::to_vec(&all)?)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path)?;
        Ok(())
    }
}
