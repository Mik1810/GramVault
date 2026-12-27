//! Downloads, opens and exports that go on beside the other commands: each is
//! looked at again until TDLib has its files, and then has its one reply. The
//! end of the session drops them without.
use super::*;

/// A download, open or export waiting for TDLib to finish fetching files.
pub(super) struct Read<I> {
    pub(super) id: I,
    pub(super) label: &'static str,
    pub(super) job: Job,
}

pub(super) enum Job {
    /// Download, or Open when `open`: both save into `destination`.
    Download {
        node: NodeId,
        destination: PathBuf,
        open: bool,
        copy_check: CopyCheck,
    },
    /// `root` is the export folder once the first pass created it.
    Export {
        destination: PathBuf,
        root: Option<PathBuf>,
    },
}

/// Tries the read once. `Some` while TDLib is still fetching; otherwise
/// the outcome has been reported and the read is over.
async fn advance_read<I>(
    live: &mut LiveSession,
    vault: Option<&LiveVault>,
    mut read: Read<I>,
    sink: &mut dyn DriverSink<I>,
) -> Option<Read<I>> {
    let outcome = match vault {
        None => Err(UserError::from(CommandError::NoVault)),
        Some(open) => {
            let result = match &mut read.job {
                Job::Download {
                    node,
                    destination,
                    open: opening,
                    copy_check,
                } => {
                    open.deliver_file(live, *node, destination, *opening, copy_check)
                        .await
                }
                Job::Export { destination, root } => {
                    match open.export_step(live, destination, root.as_deref()).await {
                        Ok(crate::vault::ExportStep::Running(folder)) => {
                            *root = Some(folder);
                            return Some(read);
                        }
                        Ok(crate::vault::ExportStep::Done(report)) => Ok(report),
                        Err(error) => Err(error),
                    }
                }
            };
            match result {
                Err(crate::vault::VaultError::Download(
                    crate::transfers::DownloadError::InProgress,
                )) => return Some(read),
                result => result.map_err(UserError::from),
            }
        }
    };
    sink.finished(read.id, read.label, outcome);
    None
}

/// The reads going on, all of the open archive.
pub(super) struct Reads<I>(Vec<Read<I>>);

impl<I> Default for Reads<I> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<I> Reads<I> {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The one shown as the task of the driver.
    pub(super) fn label(&self) -> Option<&'static str> {
        self.0.first().map(|read| read.label)
    }

    pub(super) async fn begin(
        &mut self,
        live: &mut LiveSession,
        vault: Option<&LiveVault>,
        read: Read<I>,
        sink: &mut dyn DriverSink<I>,
    ) {
        self.0.extend(advance_read(live, vault, read, sink).await);
    }

    pub(super) async fn advance(
        &mut self,
        live: &mut LiveSession,
        vault: Option<&LiveVault>,
        sink: &mut dyn DriverSink<I>,
    ) {
        for read in std::mem::take(&mut self.0) {
            self.begin(live, vault, read, sink).await;
        }
    }

    /// Reads belong to the open vault: a vault change ends them.
    pub(super) fn end(&mut self, sink: &mut dyn DriverSink<I>) {
        for read in self.0.drain(..) {
            sink.finished(
                read.id,
                read.label,
                Err(UserError::from(CommandError::VaultChanged)),
            );
        }
    }
}
