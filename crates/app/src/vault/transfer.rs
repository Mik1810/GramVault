//! Files dropped on Explorer and single-file downloads (#25).
//!
//! Dropped folders go through the folder import (one job each); dropped
//! files become one upload intention each, checked for name collisions
//! before anything is queued. The command returns once everything is queued;
//! the driver's background steps upload and confirm. A download writes a
//! verified copy into the destination folder and never replaces a file
//! already there.
use super::watched::{Watched, WatchedDocument};
use super::{CopyCheck, LiveVault, MAX_FILE_BYTES, VaultError};
use crate::cache::{Conflict, ExportOutcome};
use crate::driver::PictureOf;
use crate::folders::ImportService;
use crate::live_session::LiveSession;
use crate::previews::{Asked, Pictures};
use crate::remote::RemoteError;
use crate::stream::{Document, OpenStream, Piece, StreamError, close_documents};
use crate::transfers::{clear_reader_copy, fetch_messages, reader_file};
use gramvault_catalog::{
    CatalogError,
    content::ContentRef,
    outbox::{DataPlan, Intention},
    queries::RemoteAvailability,
};
use gramvault_domain::{
    BlobId, Hash256, LogicalName, NodeId, NodeKind, OperationId, VersionId,
    commands::{Action, Command},
};
use gramvault_protocol::{crypto::SealedLayout, scalars::RemoteLocator};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Upper bound for the items of one drop.
pub const MAX_DROPPED: usize = 1000;

/// Above this size "Open" reuses an unchanged copy (same size and dates)
/// without reading it again; up to it, the copy's SHA-256 is checked at every
/// opening (BUG-01). Rereading a larger file would make each opening wait.
pub const QUICK_OPEN_ABOVE: u64 = 1_000_000_000;

/// Whether "Open" may trust the metadata of a copy of size bytes.
fn quick_open(open: bool, size: u64) -> bool {
    open && size > QUICK_OPEN_ABOVE
}

fn gone(availability: RemoteAvailability) -> bool {
    matches!(
        availability,
        RemoteAvailability::Missing | RemoteAvailability::Inaccessible
    )
}

/// Why a dropped path was not queued; shown next to its name.
fn skipped(path: &Path, reason: &str) -> Value {
    json!({
        "name": path.file_name().map(|name| name.to_string_lossy().into_owned()),
        "reason": reason,
    })
}

/// Between two commands: a large film can be in hundreds of parts.
const CLEARED_AT_ONCE: usize = 8;

/// Every document that opening `content` may ask for.
fn to_watch(content: &ContentRef) -> Vec<WatchedDocument> {
    if content.parts.is_empty() {
        let bytes = content.stored.map_or(content.size, |(bytes, _)| bytes);
        let copies = content.copies.iter().map(|copy| copy.locator);
        copies
            .map(|locator| WatchedDocument { locator, bytes })
            .collect()
    } else {
        let parts = content.parts.iter();
        parts
            .map(|part| WatchedDocument {
                locator: part.locator,
                bytes: part.stored.map_or(part.size, |(bytes, _)| bytes),
            })
            .collect()
    }
}

/// The document that carries the small picture of `content` (#121): the whole
/// file or its first part. None for one that is gone, or encrypted.
fn pictured(version: VersionId, content: &ContentRef) -> Option<Asked> {
    if content.stored.is_some() || content.parts.iter().any(|part| part.stored.is_some()) {
        return None;
    }
    let (document, bytes) = match content.parts.first() {
        Some(part) => (!gone(part.availability)).then_some((part.locator, part.size)),
        None => content
            .copies
            .iter()
            .find(|copy| !gone(copy.availability))
            .map(|copy| (copy.locator, content.size)),
    }?;
    Some(Asked {
        version,
        document,
        bytes,
    })
}

impl LiveVault {
    /// Looks for the small pictures of `files` (#121) and has them brought to
    /// `pictures`, which also tells the versions that have one.
    pub(crate) async fn open_pictures(
        &self,
        live: &mut LiveSession,
        pictures: &Pictures,
        files: &[PictureOf],
    ) {
        // Telegram could see them: such an archive has none.
        if self.seed.recipient_sha256.is_some() {
            return pictures.open(live, vec![]);
        }
        let chat = self.chat_id();
        let mut asked = Vec::with_capacity(files.len());
        for file in files {
            // One deleted or replaced meanwhile only has no picture.
            let content = self
                .handle()
                .version_content(self.vault(), file.node, file.version)
                .await;
            asked.extend(
                content
                    .ok()
                    .and_then(|content| pictured(file.version, &content))
                    .filter(|one| one.document.chat_id.get() == chat),
            );
        }
        pictures.open(live, asked);
    }

    /// Opens the current content of `node` for a player (#117), which reads
    /// it by ranges while this session does other things; also its name.
    pub async fn open_stream(
        &self,
        live: &mut LiveSession,
        node: NodeId,
    ) -> Result<(OpenStream, String), VaultError> {
        let content = self.handle().node_content(self.vault(), node).await?;
        let name = self
            .handle()
            .node(self.vault(), node)
            .await?
            .and_then(|node| node.name)
            .ok_or(CatalogError::NotFound)?;
        if content.size == 0 {
            return Err(StreamError::Unsupported.into());
        }
        let sealed = content.stored.is_some() || content.parts.iter().any(|p| p.stored.is_some());
        if sealed {
            // The same check as a download.
            let key = self.archive_key.as_ref().ok_or(CatalogError::Locked)?;
            let expected = self.handle().vault(self.vault()).await?.recipient_sha256;
            if expected != Some(key.recipient_sha256().into()) {
                return Err(CatalogError::WrongKey.into());
            }
        }
        // The same authority as a download, verified now.
        drop(self.documents(live).await?);
        // Before anything is asked for: a crash can come at any moment.
        let watched = self.watched();
        let all = to_watch(&content);
        let noted: Vec<_> = all.iter().copied().zip(watched.note(&all)).collect();
        let mut documents = Vec::new();
        let opened = self.open_documents(live, &content, &mut documents).await;
        match (opened, live.reader_requests()) {
            (Ok(()), Some(requests)) => {
                let stream = OpenStream::new(requests, documents, watched, &noted);
                Ok((stream, name.as_str().to_owned()))
            }
            (opened, _) => {
                // The rest, as the copies only tried, is looked at again later.
                watched.forget(&close_documents(documents, live).await);
                Err(opened.err().unwrap_or(StreamError::Revoked.into()))
            }
        }
    }

    /// Finds and leases the documents that hold `content`, in order: one copy
    /// of a file in one document, or all its parts.
    async fn open_documents(
        &self,
        live: &mut LiveSession,
        content: &ContentRef,
        documents: &mut Vec<Document>,
    ) -> Result<(), VaultError> {
        if content.parts.is_empty() {
            let mut failure = VaultError::Remote(RemoteError::Missing);
            for copy in &content.copies {
                let what = (content.size, content.sha256, content.stored);
                match self
                    .open_document(live, copy.locator, copy.availability, what)
                    .await
                {
                    Ok(document) => {
                        documents.push(document);
                        return Ok(());
                    }
                    Err(error @ VaultError::Remote(_)) => failure = error,
                    Err(error) => return Err(error),
                }
            }
            return Err(failure);
        }
        // Nothing is asked when one is known to be missing.
        if content.parts.iter().any(|part| gone(part.availability)) {
            return Err(VaultError::Remote(RemoteError::Missing));
        }
        let locators: Vec<_> = content.parts.iter().map(|part| part.locator).collect();
        fetch_messages(live, &locators).await;
        for part in &content.parts {
            let what = (part.size, part.sha256, part.stored);
            let document = self
                .open_document(live, part.locator, part.availability, what)
                .await?;
            documents.push(document);
        }
        Ok(())
    }

    async fn open_document(
        &self,
        live: &mut LiveSession,
        locator: RemoteLocator,
        availability: RemoteAvailability,
        (size, sha256, stored): (u64, Hash256, Option<(u64, Hash256)>),
    ) -> Result<Document, VaultError> {
        if gone(availability) {
            return Err(VaultError::Remote(RemoteError::Missing));
        }
        let (bytes, hash) = stored.unwrap_or((size, sha256));
        // Before anything is asked of Telegram.
        let seal = match stored {
            None => None,
            Some(_) => Some((
                SealedLayout::new(size, bytes).ok_or(StreamError::Mismatch)?,
                self.archive_key.clone().ok_or(CatalogError::Locked)?,
            )),
        };
        let (file, lease, begun) = reader_file(live, locator, bytes, &self.paths.staging)
            .await
            .map_err(|error| match error {
                RemoteError::InProgress => StreamError::AlreadyOpen.into(),
                error => VaultError::Remote(error),
            })?;
        let piece = match seal {
            None => Piece::plain(file, size),
            Some((layout, key)) => Piece::sealed(file, layout, key),
        };
        if begun {
            piece.touch();
        }
        Ok((piece, hash, lease, WatchedDocument { locator, bytes }))
    }

    fn watched(&self) -> Watched {
        Watched::new(&self.paths.config)
    }

    /// Deletes the copies a player left when the app was stopped with a film
    /// open. Only for when no player is open and no download is queued: one
    /// may be of the same file, and would start again. Returns how many
    /// documents need no more looking after.
    pub(crate) async fn clear_watched(&self, live: &mut LiveSession) -> usize {
        let mut gone = Vec::new();
        for document in self.watched().next(CLEARED_AT_ONCE) {
            match clear_reader_copy(live, document.locator, document.bytes).await {
                // A message no longer there: its file cannot be found again.
                Ok(()) | Err(RemoteError::Missing) => gone.push(document),
                // Perhaps no answer: the commands must not wait for more. The
                // others come first the next time.
                Err(RemoteError::Unavailable) => break,
                Err(_) => {}
            }
        }
        self.watched().forget(&gone);
        gone.len()
    }

    /// Uploads dropped files and folders below `parent` (the root by default).
    pub async fn import_paths(
        &self,
        paths: &[PathBuf],
        parent: Option<NodeId>,
    ) -> Result<Value, VaultError> {
        let parent = parent.unwrap_or(self.seed.root_id);
        let uploads = self.uploads()?;
        let importer = ImportService::new(self.handle(), uploads.clone());
        let (mut files, mut folders) = (0_u64, 0_u64);
        let mut skipped_items = Vec::new();
        for path in paths.iter().take(MAX_DROPPED) {
            let metadata = match std::fs::symlink_metadata(path) {
                Ok(metadata) if !crate::transfers::is_link(&metadata) => metadata,
                Ok(_) => {
                    skipped_items.push(skipped(path, "link"));
                    continue;
                }
                Err(_) => {
                    skipped_items.push(skipped(path, "unreadable"));
                    continue;
                }
            };
            if metadata.is_file() && metadata.len() > MAX_FILE_BYTES {
                skipped_items.push(skipped(path, "too_large"));
                continue;
            }
            if metadata.is_dir() {
                match importer.import_folder(path, parent).await {
                    Ok(_) => folders += 1,
                    Err(error) => skipped_items.push(skipped(path, &error.to_string())),
                }
                continue;
            }
            let Some(name) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| LogicalName::new(name).ok())
            else {
                skipped_items.push(skipped(path, "invalid_name"));
                continue;
            };
            let command = Command {
                operation_id: OperationId::new_random(),
                vault_id: self.vault(),
                action: Action::CreateFile {
                    node_id: NodeId::new_random(),
                    parent_id: parent,
                    name,
                    version_id: VersionId::new_random(),
                    blob_id: BlobId::new_random(),
                },
            };
            // A name already used in the folder is reported, never replaced.
            if let Err(error) = self.handle().validate(command.clone()).await {
                let reason = match error {
                    CatalogError::Domain(gramvault_domain::DomainError::NameConflict {
                        ..
                    }) => "name_taken".to_owned(),
                    other => other.to_string(),
                };
                skipped_items.push(skipped(path, &reason));
                continue;
            }
            match uploads
                .submit(Intention::new(
                    command,
                    DataPlan::Upload {
                        source: path.clone(),
                    },
                ))
                .await
            {
                Ok(_) => files += 1,
                Err(crate::transfers::UploadError::Staging(
                    crate::transfers::StagingError::Budget,
                )) => {
                    skipped_items.push(skipped(path, "no_space"));
                }
                // The file is staged now: another application holding it
                // open, or a change during the copy, is reported at once.
                Err(crate::transfers::UploadError::Staging(crate::transfers::StagingError::Io)) => {
                    skipped_items.push(skipped(path, "in_use"));
                }
                Err(crate::transfers::UploadError::Staging(
                    crate::transfers::StagingError::SourceChanged
                    | crate::transfers::StagingError::InvalidSource,
                )) => skipped_items.push(skipped(path, "changed")),
                Err(error) => skipped_items.push(skipped(path, &error.to_string())),
            }
        }
        if paths.len() > MAX_DROPPED {
            skipped_items.push(json!({ "name": null, "reason": "too_many_items" }));
        }
        // Queued only: background steps upload and confirm, so the window
        // stays usable during a long upload.
        Ok(json!({
            "queued": true,
            "files": files,
            "folders": folders,
            "skipped": skipped_items,
        }))
    }

    /// Uploads `source` as the new content of the file `node`, which keeps
    /// its name and place (a file changed in a folder outside the app, #52).
    /// Returns once queued, like a drop.
    pub async fn upload_version(&self, node: NodeId, source: &Path) -> Result<Value, VaultError> {
        let metadata = std::fs::symlink_metadata(source).map_err(|_| VaultError::SourceMissing)?;
        if crate::transfers::is_link(&metadata) || !metadata.is_file() {
            return Err(VaultError::SourceMissing);
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err(crate::transfers::StagingError::Budget.into());
        }
        let current = self
            .handle()
            .node(self.vault(), node)
            .await?
            .filter(|current| current.kind == NodeKind::File && !current.trashed)
            .ok_or(CatalogError::NotFound)?;
        let command = Command {
            operation_id: OperationId::new_random(),
            vault_id: self.vault(),
            action: Action::AddFileVersion {
                node_id: node,
                expected_revision: current.revision,
                version_id: VersionId::new_random(),
                blob_id: BlobId::new_random(),
            },
        };
        self.handle().validate(command.clone()).await?;
        match self
            .uploads()?
            .submit(Intention::new(
                command,
                DataPlan::Upload {
                    source: source.to_owned(),
                },
            ))
            .await
        {
            Ok(_) => Ok(json!({ "queued": true })),
            Err(crate::transfers::UploadError::Staging(error)) => Err(error.into()),
            Err(crate::transfers::UploadError::Catalog(error)) => Err(error.into()),
            Err(crate::transfers::UploadError::Remote(error)) => Err(VaultError::Remote(error)),
            Err(crate::transfers::UploadError::Worker) => Err(VaultError::Io),
        }
    }

    /// Writes the current version of a file into `destination` (Download) and,
    /// with `open`, opens it there with the system association (Open). A copy
    /// GramVault wrote earlier and still intact is reused; otherwise the bytes
    /// come from the verified cache, or are downloaded and verified first.
    /// An existing file with the same name is kept: the copy gets a number.
    pub(crate) async fn deliver_file(
        &self,
        live: &mut LiveSession,
        node: NodeId,
        destination: &Path,
        open: bool,
        copy_check: &mut CopyCheck,
    ) -> Result<Value, VaultError> {
        if !destination.is_absolute()
            || self.reached(destination).await? != crate::transfers::reach::Found::Folder
        {
            return Err(CatalogError::InvalidOptions.into());
        }
        let content = self.handle().node_content(self.vault(), node).await?;
        let name = self
            .handle()
            .node(self.vault(), node)
            .await?
            .and_then(|node| node.name)
            .ok_or(CatalogError::NotFound)?;
        // Replaced meanwhile: nobody waits for the version before.
        if let Some(before) = copy_check.blob().filter(|blob| *blob != content.blob_id) {
            self.abandon_file(live, before, destination).await;
        }
        let copies = super::copies::LocalCopies::new(&self.paths.config);
        let found = copy_check
            .poll(
                &copies,
                node,
                &content,
                &name,
                destination,
                quick_open(open, content.size),
            )
            .await?;
        let reused = found.is_some();
        let path = match found {
            Some(path) => path,
            None => {
                let downloads = self.downloads()?;
                let outcome = {
                    let docs = self.reading(live).await?;
                    downloads
                        .export_node(node, destination, Conflict::Rename, &docs)
                        .await?
                };
                let path = match outcome {
                    ExportOutcome::Written(path) | ExportOutcome::Skipped(path) => path,
                };
                copies.remember(node, content.blob_id, &name, &path);
                path
            }
        };
        if open {
            gramvault_platform::open::open_with_default_app(&path)
                .map_err(|_| VaultError::Download(crate::transfers::DownloadError::Open))?;
        }
        Ok(json!({
            "saved": path.to_string_lossy(),
            "name": path.file_name().map(|name| name.to_string_lossy().into_owned()),
            "reused": reused,
            "opened": open,
        }))
    }

    /// Bounds TDLib's own file cache to `max_bytes`. Nothing is deleted while
    /// a transfer runs, and files younger than an hour are kept by TDLib.
    pub async fn trim_tdlib_cache(
        &self,
        live: &mut LiveSession,
        max_bytes: u64,
    ) -> Result<Value, VaultError> {
        let busy = live.transfer_progress().is_some();
        let docs = self.documents(live).await?;
        let outcome = docs
            .limit_tdlib_cache(max_bytes, busy)
            .await
            .map_err(VaultError::Remote)?;
        Ok(match outcome {
            crate::transfers::TdCacheLimit::Applied { size_bytes } => {
                json!({ "applied": true, "tdlib_bytes": size_bytes })
            }
            crate::transfers::TdCacheLimit::Deferred => json!({ "applied": false }),
        })
    }

    /// Disk used by TDLib's own files. GramVault keeps no copy of its own.
    pub async fn cache_usage(&self, live: &mut LiveSession) -> Result<Value, VaultError> {
        let docs = self.documents(live).await?;
        let tdlib = docs.tdlib_cache_bytes().await.map_err(VaultError::Remote)?;
        Ok(json!({ "tdlib_bytes": tdlib }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gramvault_catalog::content::{PartCopy, RemoteCopy};
    use gramvault_protocol::scalars::{ChatId, MessageId};

    #[test]
    fn a_picture_is_looked_for_in_the_first_document_that_is_there() {
        let at = |id: i64| RemoteLocator {
            chat_id: ChatId::new(-100).unwrap(),
            message_id: MessageId::new(id).unwrap(),
        };
        let hash = Hash256::from_bytes([1; 32]);
        let version = VersionId::new_random();
        let copy = |id, availability| RemoteCopy {
            locator: at(id),
            availability,
        };
        let mut content = ContentRef {
            blob_id: BlobId::new_random(),
            size: 900,
            sha256: hash,
            stored: None,
            copies: vec![
                copy(1, RemoteAvailability::Missing),
                copy(2, RemoteAvailability::Unknown),
            ],
            parts: vec![],
        };
        let asked = |content: &ContentRef| {
            pictured(version, content).map(|one| (one.document.message_id.get(), one.bytes))
        };
        assert_eq!(asked(&content), Some((2, 900)));
        // An encrypted one never is.
        content.stored = Some((950, hash));
        assert_eq!(asked(&content), None);
        content.stored = None;
        content.copies.truncate(1);
        assert_eq!(asked(&content), None);

        let part = |index, stored| PartCopy {
            index,
            size: 400,
            sha256: hash,
            stored,
            locator: at(10 + i64::from(index)),
            availability: RemoteAvailability::Available,
        };
        content.copies.clear();
        content.parts = vec![part(1, None), part(2, None)];
        assert_eq!(asked(&content), Some((11, 400)));
        content.parts[1] = part(2, Some((450, hash)));
        assert_eq!(asked(&content), None);
    }

    #[test]
    fn open_checks_every_copy_up_to_one_gigabyte() {
        assert!(!quick_open(true, 100));
        assert!(!quick_open(true, QUICK_OPEN_ABOVE));
        assert!(quick_open(true, QUICK_OPEN_ABOVE + 1));
        assert!(
            !quick_open(false, QUICK_OPEN_ABOVE + 1),
            "Download always checks"
        );
    }
}
