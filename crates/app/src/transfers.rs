mod cancel;
pub(crate) mod disk;
mod download;
mod leases;
pub(crate) mod reach;
mod retry;
mod scheduler;
mod staging;
mod tdlib;
mod upload;

pub use cancel::{CancelOutcome, CancelRegistry, CancelService, CancelToken};
pub(crate) use download::{
    Attempts, Folders, Step, abandon_queued_assembly, append_part, assembly_name,
    discard_assemblies, discard_queued_assembly, give_up_queued_assembly, queued_directory,
};
pub use download::{DownloadError, DownloadService, DownloadTransport};
pub use leases::FileLease;
pub(crate) use leases::wanted as reader_copy_wanted;
pub use retry::{FailureClass, RetryDecision, RetryPolicy, classify};
pub use scheduler::{
    Clock, JobKey, Lane, Limits, ParkReason, Placement, ReadyQueue, Scheduler, SchedulerHandle,
    SchedulerStats, SystemClock, placement,
};
pub use staging::{PartedFile, Prepared, StagedFile, Stager, StagingError};
pub(crate) use staging::{
    is_link, open_regular, open_staged, read_stable, same_content, same_snapshot, stream_until,
    verify_download, verify_until,
};
pub(crate) use tdlib::control_name;
pub(crate) use tdlib::download_cached;
pub(crate) use tdlib::forget_stall;
pub(crate) use tdlib::release_tdlib_copy;
pub(crate) use tdlib::restore_holds;
pub(crate) use tdlib::{MirrorStep, mirror_file, mirror_step, stop_mirror};
pub use tdlib::{TD_CACHE_IMMUNITY_SECONDS, TdCacheLimit, TdDocuments};
pub(crate) use tdlib::{abandon_check, abandon_download, release_kept};
pub(crate) use tdlib::{clear_reader_copy, close_reader_copy, fetch_messages, reader_file};
pub use upload::{
    ExpectedDocument, MissingEvents, UploadError, UploadService, UploadStep, UploadTransport,
};
