//! The documents a player has open (#117), in `config/watched.json`.
//!
//! What it downloads is deleted when it closes. After a crash or a power cut
//! nobody would: the note is still there, and the next time the archive is
//! open and quiet those copies go. Without the note they would only fall
//! under the limit of TDLib's whole cache.
use gramvault_protocol::scalars::RemoteLocator;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// A document as the catalog knows it: TDLib's file ids change at each start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedDocument {
    pub locator: RemoteLocator,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct Watched {
    file: PathBuf,
}

impl Watched {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            file: config_dir.join("watched.json"),
        }
    }

    /// The documents noted; none when the note is not JSON of ours any more:
    /// their copies are then left to the limit of the cache.
    pub fn all(&self) -> io::Result<Vec<WatchedDocument>> {
        match fs::read(&self.file) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// On the disk before the name changes: it must outlive a power cut.
    fn save(&self, all: &[WatchedDocument]) -> io::Result<()> {
        if all.is_empty() {
            return match fs::remove_file(&self.file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let folder = self.file.parent().unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(&serde_json::to_vec(all)?)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.file)?;
        Ok(())
    }

    /// Notes documents about to be asked for. Tells, for each, whether it was
    /// there already: left by a crash and not deleted yet.
    pub fn note(&self, documents: &[WatchedDocument]) -> Vec<bool> {
        let noted = self.all().and_then(|mut all| {
            let already: Vec<_> = documents.iter().map(|one| all.contains(one)).collect();
            all.extend(
                documents
                    .iter()
                    .zip(&already)
                    .filter(|(_, already)| !**already)
                    .map(|(one, _)| *one),
            );
            self.save(&all).map(|()| already)
        });
        // The film is not refused for this. What is noted is not known: at
        // the end only what was surely deleted is taken off.
        noted.unwrap_or_else(|error| {
            tracing::warn!(event = "watched_not_noted", error = %error);
            vec![true; documents.len()]
        })
    }

    /// Their copies are gone.
    pub fn forget(&self, documents: &[WatchedDocument]) {
        if documents.is_empty() {
            return;
        }
        let forgotten = self.all().and_then(|mut all| {
            all.retain(|one| !documents.contains(one));
            self.save(&all)
        });
        if let Err(error) = forgotten {
            tracing::warn!(event = "watched_not_forgotten", error = %error);
        }
    }

    /// The next `count` documents to look at. They go to the end, so that one
    /// that cannot be deleted does not hold the others back.
    pub fn next(&self, count: usize) -> Vec<WatchedDocument> {
        let Ok(mut all) = self.all() else {
            return Vec::new();
        };
        let count = count.min(all.len());
        let next = all[..count].to_vec();
        if count < all.len() {
            all.rotate_left(count);
            let _ = self.save(&all);
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gramvault_protocol::scalars::{ChatId, MessageId};

    fn document(message: i64) -> WatchedDocument {
        WatchedDocument {
            locator: RemoteLocator {
                chat_id: ChatId::new(-100).unwrap(),
                message_id: MessageId::new(message).unwrap(),
            },
            bytes: 7,
        }
    }

    #[test]
    fn the_note_outlives_whoever_wrote_it() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (document(1), document(2), document(3));
        assert_eq!(Watched::new(dir.path()).note(&[a, b]), [false, false]);
        // Another start of the app.
        let watched = Watched::new(dir.path());
        assert_eq!(watched.all().unwrap(), [a, b]);
        assert_eq!(watched.note(&[b, c]), [true, false]);
        assert_eq!(watched.all().unwrap(), [a, b, c]);
        watched.forget(&[b, c]);
        assert_eq!(watched.all().unwrap(), [a]);
        watched.forget(&[a]);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        watched.forget(&[a]);
    }

    #[test]
    fn a_damaged_note_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("watched.json"), b"[{").unwrap();
        let watched = Watched::new(dir.path());
        assert!(watched.all().unwrap().is_empty());
        watched.note(&[document(1)]);
        assert_eq!(watched.all().unwrap(), [document(1)]);
    }

    #[test]
    fn a_note_that_cannot_be_read_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in its place: reading fails, and not because it is missing.
        fs::create_dir(dir.path().join("watched.json")).unwrap();
        let watched = Watched::new(dir.path());
        assert!(watched.all().is_err());
        assert_eq!(watched.note(&[document(1)]), [true]);
        watched.forget(&[document(1)]);
        assert!(watched.next(1).is_empty());
        assert!(dir.path().join("watched.json").is_dir());
    }

    #[test]
    fn a_stubborn_document_lets_the_others_through() {
        let dir = tempfile::tempdir().unwrap();
        let watched = Watched::new(dir.path());
        let (a, b, c) = (document(1), document(2), document(3));
        watched.note(&[a, b, c]);
        assert_eq!(watched.next(2), [a, b]);
        watched.forget(&[b]);
        assert_eq!(watched.next(2), [c, a]);
        watched.forget(&[c]);
        assert_eq!(watched.next(2), [a]);
        assert_eq!(watched.next(2), [a]);
    }
}
