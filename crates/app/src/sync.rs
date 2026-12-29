//! Synced folders (#96): a folder of this PC copied into a folder of the
//! archive when the user asks. One way only, and nothing is ever removed,
//! here or there. Platform-neutral.
mod apply;
mod auto;
mod exclude;
mod plan;
mod run;
mod state;

pub use apply::{
    Block, BlockResult, Content, Entry, Link, MAX_BLOCK_ENTRIES, MAX_WATCHED, Watched, apply, stop,
    version_may_be_retried,
};
pub use auto::{
    Failed, Fingerprint, Hold, Memory, Paused, fingerprint, pause_needed, without_failed,
};
pub use exclude::{Exclusions, InvalidExclusion, MAX_EXCLUSIONS};
pub use run::{Left, Run};

pub(crate) use plan::online_only;
pub use plan::{
    Change, Item, NewFolder, Origin, ParentRef, Plan, ScanError, Seen, Skip, Skipped, build,
    path_in,
};
pub use state::{
    CachedHash, FolderError, HashCache, LastRun, SyncConfig, SyncFolder, check_source,
};
