//! Download, open and export of catalog files (#17). Bytes reach the user
//! only from the verified cache: a download is a temporary source until its
//! size and SHA-256 match the catalog.
use crate::{
    cache::{BlobCache, CacheError, Conflict, ExportOutcome, Lease},
    remote::{RemoteBackend, RemoteError},
};
use gramvault_catalog::{
    CatalogError, CatalogHandle, content::ContentRef, queries::RemoteAvailability,
};
use gramvault_domain::{BlobId, NodeId, VaultId};
use gramvault_protocol::scalars::{RemoteLocator, Timestamp};
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Writes one physical copy to an exclusive new file at `staging`. The
/// implementation re-reads the message for a fresh file reference instead of
/// trusting a stored TDLib file ID.
pub trait DownloadTransport {
    fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send;
}

impl<T: RemoteBackend> DownloadTransport for T {
    fn download(
        &self,
        locator: RemoteLocator,
        expected_bytes: u64,
        staging: PathBuf,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send {
        self.download_document(locator, staging, expected_bytes)
    }
}

/// Hands a file to the system association; replaced in tests.
pub trait Opener {
    fn open(&self, path: &Path) -> io::Result<()>;
}

pub struct SystemOpener;

impl Opener for SystemOpener {
    fn open(&self, path: &Path) -> io::Result<()> {
        gramvault_platform::open::open_with_default_app(path)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error("no accessible copy of this file is known")]
    NoCopy,
    #[error("access to the vault channel was denied")]
    Denied,
    #[error("Telegram is unreachable; only files already in the cache can be opened")]
    Offline,
    #[error("every copy failed verification; the file was not opened")]
    Corrupt,
    #[error("the file could not be opened by any application")]
    Open,
    /// TDLib is still downloading: the same call completes later.
    #[error("download still in progress")]
    InProgress,
}

#[derive(Clone)]
pub struct DownloadService {
    catalog: CatalogHandle,
    vault: VaultId,
    cache: BlobCache,
}

impl DownloadService {
    pub fn new(catalog: CatalogHandle, vault: VaultId, cache: BlobCache) -> Self {
        Self {
            catalog,
            vault,
            cache,
        }
    }

    pub fn cache(&self) -> &BlobCache {
        &self.cache
    }

    pub async fn fetch_node(
        &self,
        node: NodeId,
        transport: &impl DownloadTransport,
    ) -> Result<Lease, DownloadError> {
        let content = self.catalog.node_content(self.vault, node).await?;
        self.fetch(content, transport).await
    }

    pub async fn fetch_blob(
        &self,
        blob: BlobId,
        transport: &impl DownloadTransport,
    ) -> Result<Lease, DownloadError> {
        let content = self.catalog.blob_content(self.vault, blob).await?;
        self.fetch(content, transport).await
    }

    async fn fetch(
        &self,
        content: ContentRef,
        transport: &impl DownloadTransport,
    ) -> Result<Lease, DownloadError> {
        let _flight = self.cache.flight(content.blob_id).await;
        if let Some(lease) = self.cache.lookup(&content).await? {
            return Ok(lease);
        }
        let mut failure = DownloadError::NoCopy;
        for copy in &content.copies {
            if matches!(
                copy.availability,
                RemoteAvailability::Missing | RemoteAvailability::Inaccessible
            ) {
                continue;
            }
            let partial = self.cache.partial_path(content.blob_id);
            match transport
                .download(copy.locator, content.size, partial.clone())
                .await
            {
                Ok(()) => match self.cache.publish(&content, partial).await {
                    Ok(lease) => {
                        self.mark(copy.locator, RemoteAvailability::Available).await;
                        return Ok(lease);
                    }
                    // This copy's bytes differ; another copy may still be valid.
                    Err(CacheError::Corrupt) => failure = DownloadError::Corrupt,
                    Err(error) => return Err(error.into()),
                },
                Err(RemoteError::InProgress) => {
                    discard(partial).await;
                    return Err(DownloadError::InProgress);
                }
                Err(error) => {
                    discard(partial).await;
                    failure = match error {
                        RemoteError::Missing => {
                            self.mark(copy.locator, RemoteAvailability::Missing).await;
                            DownloadError::NoCopy
                        }
                        RemoteError::Denied => {
                            self.mark(copy.locator, RemoteAvailability::Inaccessible)
                                .await;
                            DownloadError::Denied
                        }
                        // Transient: the recorded availability is not changed.
                        RemoteError::Budget
                        | RemoteError::Unavailable
                        | RemoteError::InProgress => DownloadError::Offline,
                    };
                }
            }
        }
        Err(failure)
    }

    async fn mark(&self, locator: RemoteLocator, state: RemoteAvailability) {
        if let Some(at) = Timestamp::from_system_time(SystemTime::now()) {
            // Availability is advisory; a failed update must not hide the result.
            let _ = self
                .catalog
                .mark_remote(self.vault, locator, state, at)
                .await;
        }
    }

    /// Opens a named copy of the current version with the system association.
    pub async fn open_node(
        &self,
        node: NodeId,
        transport: &impl DownloadTransport,
        opener: &impl Opener,
    ) -> Result<PathBuf, DownloadError> {
        let name = self.name(node).await?;
        let lease = self.fetch_node(node, transport).await?;
        let copy = self.cache.open_copy(&lease, &name).await?;
        opener.open(&copy).map_err(|_| DownloadError::Open)?;
        Ok(copy)
    }

    pub async fn export_node(
        &self,
        node: NodeId,
        destination: &Path,
        conflict: Conflict,
        transport: &impl DownloadTransport,
    ) -> Result<ExportOutcome, DownloadError> {
        let name = self.name(node).await?;
        let lease = self.fetch_node(node, transport).await?;
        Ok(self
            .cache
            .export(&lease, destination, &name, conflict)
            .await?)
    }

    async fn name(&self, node: NodeId) -> Result<gramvault_domain::LogicalName, DownloadError> {
        let node = self
            .catalog
            .node(self.vault, node)
            .await?
            .ok_or(CatalogError::NotFound)?;
        Ok(node.name.ok_or(CatalogError::NotFound)?)
    }
}

async fn discard(partial: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(partial)).await;
}
