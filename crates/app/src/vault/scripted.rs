//! Reading from the open archive for a caller that waits for the answer, as
//! the command line does (#128): the call ends when the files are written.
//! Nothing here sends anything to the channel, notes anything to be resumed
//! or runs the queue of the app.
use super::{LiveVault, VaultError};
use crate::{
    cache::{Conflict, ExportOutcome},
    folders::{ExportReport, export_folder},
    live_session::LiveSession,
};
use gramvault_domain::NodeId;
use std::path::Path;

impl LiveVault {
    /// The current version of the file `node` into `destination`. A name
    /// already taken there is never overwritten.
    pub async fn download_file(
        &self,
        live: &mut LiveSession,
        node: NodeId,
        destination: &Path,
    ) -> Result<ExportOutcome, VaultError> {
        let downloads = self.downloads()?;
        let docs = self.reading(live).await?;
        Ok(downloads
            .export_node(node, destination, Conflict::Rename, &docs)
            .await?)
    }

    /// The folder `node` (None: the whole archive) into a new folder inside
    /// `destination`, with its manifest, checked at the end.
    pub async fn export_subtree(
        &self,
        live: &mut LiveSession,
        node: Option<NodeId>,
        destination: &Path,
    ) -> Result<ExportReport, VaultError> {
        let downloads = self.downloads()?;
        let (handle, vault) = (self.handle(), self.vault());
        let docs = self.reading(live).await?;
        Ok(export_folder(&downloads, &handle, vault, node, destination, &docs, None).await?)
    }
}
