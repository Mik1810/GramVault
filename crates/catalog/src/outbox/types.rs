use gramvault_domain::{commands::Command, *};
use gramvault_protocol::scalars::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

macro_rules! states {
    ($name:ident {$($variant:ident => $value:literal),+ $(,)?}) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize)]
        pub enum $name {$(#[serde(rename=$value)] $variant),+}
        impl $name {
            pub fn as_str(self)->&'static str {match self {$(Self::$variant=>$value),+}}
            pub(crate) fn parse(value:&str)->Result<Self,crate::CatalogError> {match value {$($value=>Ok(Self::$variant)),+,_=>Err(crate::CatalogError::Corrupt)}}
        }
    };
}
states!(OperationState {Queued=>"queued",Preparing=>"preparing",DataSending=>"data_sending",DataUnknown=>"data_unknown",ReadyToCommit=>"ready_to_commit",EventSending=>"event_sending",EventUnknown=>"event_unknown",RetryWait=>"retry_wait",Complete=>"complete",Failed=>"failed",Cancelled=>"cancelled"});
states!(FailureCode {Network=>"network",RateLimited=>"rate_limited",Permissions=>"permissions",Precondition=>"precondition",SourceChanged=>"source_changed",DiskBudget=>"disk_budget",InvalidData=>"invalid_data",SourceUnreadable=>"source_unreadable"});
states!(TransferState {Queued=>"queued",Preparing=>"preparing",Sending=>"sending",Unknown=>"unknown",Downloading=>"downloading",Verifying=>"verifying",Complete=>"complete",Failed=>"failed",Cancelled=>"cancelled"});
states!(OutboxState {Prepared=>"prepared",Sending=>"sending",Unknown=>"unknown",Confirmed=>"confirmed",Applied=>"applied",Failed=>"failed"});
states!(PartState {Pending=>"pending",Sending=>"sending",Unknown=>"unknown",Complete=>"complete"});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DataPlan {
    None,
    Upload { source: PathBuf },
}
impl DataPlan {
    pub fn requires_upload(&self) -> bool {
        matches!(self, Self::Upload { .. })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredRevision {
    pub node_id: NodeId,
    pub revision: Revision,
}
/// Local payload v1, independent of the remote protocol. Never user file bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intention {
    pub format_version: u8,
    pub command: Command,
    pub data: DataPlan,
    pub dependencies: Vec<OperationId>,
    pub revisions: Vec<RequiredRevision>,
}
impl Intention {
    pub fn new(command: Command, data: DataPlan) -> Self {
        Self {
            format_version: 1,
            command,
            data,
            dependencies: Vec::new(),
            revisions: Vec::new(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferSnapshot {
    pub phase: TransferState,
    pub staging_path: Option<PathBuf>,
    pub size: Option<u64>,
    pub sha256: Option<Hash256>,
    pub bytes_done: u64,
    pub temporary_message_id: Option<i64>,
    pub final_message_id: Option<i64>,
    pub reused_blob_id: Option<BlobId>,
    /// Encrypted archive (#90): size and SHA-256 of the sealed file of a
    /// whole upload, recorded before it is sent.
    pub stored: Option<(u64, Hash256)>,
}
/// One part of a file in parts (#87), as planned when the file was hashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartPlan {
    pub size: u64,
    pub sha256: Hash256,
}
/// The upload state of one part; `index` 1 is the document `.001`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartSnapshot {
    pub index: u16,
    pub size: u64,
    pub sha256: Hash256,
    pub phase: PartState,
    pub temporary_message_id: Option<i64>,
    pub final_message_id: Option<i64>,
    /// Encrypted archive (#90): size and SHA-256 of this part's own sealed
    /// file, recorded before it is sent.
    pub stored: Option<(u64, Hash256)>,
}
impl PartSnapshot {
    /// Bytes of the whole file before this part.
    pub fn offset(&self, parts: &[PartSnapshot]) -> u64 {
        parts
            .iter()
            .take_while(|p| p.index < self.index)
            .map(|p| p.size)
            .sum()
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenEvent {
    pub temporary_message_id: Option<i64>,
    pub seq: u64,
    pub event_id: EventId,
    pub hash: Hash256,
    pub previous_hash: Hash256,
    pub bytes: Vec<u8>,
    pub state: OutboxState,
    pub final_message_id: Option<i64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationSnapshot {
    pub intention: Intention,
    /// Acceptance time; with `priority` and the ID it forms the scheduling key.
    pub created_at: Timestamp,
    /// Upload transfer priority, 1–32, larger is more urgent; 1 without a transfer.
    pub priority: u8,
    pub state: OperationState,
    pub revision: u64,
    pub attempts: u64,
    pub resume_state: Option<OperationState>,
    pub retry_due_ms: Option<i64>,
    pub failure: Option<FailureCode>,
    pub cancel_requested: bool,
    pub transfer: Option<TransferSnapshot>,
    /// Parts of a file in parts (#87), in order; empty for a single document.
    pub parts: Vec<PartSnapshot>,
    pub event: Option<FrozenEvent>,
    pub dependencies_complete: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextStep {
    ValidateAndPrepare,
    PrepareData,
    DispatchPreparedData,
    MarkMetadataReady,
    ReconcileData,
    RevalidateAndFreeze,
    DispatchFrozenEvent,
    ReconcileEvent,
    ApplyConfirmedEvent,
    WaitForRetry { not_before_ms: i64 },
    WaitForDependencies,
    Done,
    Intervention,
    Cancelled,
}
impl OperationSnapshot {
    pub fn next_step(&self) -> NextStep {
        use OperationState::*;
        if matches!(self.state, Queued | Preparing | ReadyToCommit) && !self.dependencies_complete {
            return NextStep::WaitForDependencies;
        }
        match self.state {
            Queued => NextStep::ValidateAndPrepare,
            Preparing => {
                if !self.intention.data.requires_upload() {
                    NextStep::MarkMetadataReady
                } else if self.transfer.as_ref().is_some_and(|t| t.sha256.is_some()) {
                    NextStep::DispatchPreparedData
                } else {
                    NextStep::PrepareData
                }
            }
            DataSending => {
                if self
                    .transfer
                    .as_ref()
                    .is_some_and(|t| t.phase == TransferState::Preparing)
                    || self.next_part().is_some()
                {
                    NextStep::DispatchPreparedData
                } else {
                    NextStep::ReconcileData
                }
            }
            DataUnknown => NextStep::ReconcileData,
            ReadyToCommit => NextStep::RevalidateAndFreeze,
            EventSending => match self.event.as_ref().map(|e| e.state) {
                Some(OutboxState::Prepared) => NextStep::DispatchFrozenEvent,
                Some(OutboxState::Confirmed) => NextStep::ApplyConfirmedEvent,
                _ => NextStep::ReconcileEvent,
            },
            EventUnknown => NextStep::ReconcileEvent,
            RetryWait => NextStep::WaitForRetry {
                not_before_ms: self.retry_due_ms.unwrap_or(i64::MAX),
            },
            Complete => NextStep::Done,
            Failed => NextStep::Intervention,
            Cancelled => NextStep::Cancelled,
        }
    }

    /// The part to send next: the first one not complete, while no part is
    /// in flight (sending or unknown). None for a single document.
    pub fn next_part(&self) -> Option<&PartSnapshot> {
        let first = self.parts.iter().find(|p| p.phase != PartState::Complete)?;
        (first.phase == PartState::Pending
            && !self
                .parts
                .iter()
                .any(|p| matches!(p.phase, PartState::Sending | PartState::Unknown)))
        .then_some(first)
    }

    /// Its data was given to Telegram, and is not known to have arrived.
    pub fn sends_data(&self) -> bool {
        matches!(
            self.state,
            OperationState::DataSending | OperationState::DataUnknown
        ) && self.next_step() == NextStep::ReconcileData
    }

    /// Its data is still to be sent and nothing of it is on its way: it can
    /// wait for as long as the user wants.
    pub fn can_be_held(&self) -> bool {
        match self.next_step() {
            NextStep::ValidateAndPrepare
            | NextStep::PrepareData
            | NextStep::DispatchPreparedData => true,
            NextStep::WaitForRetry { .. } => matches!(
                self.resume_state,
                Some(OperationState::Preparing | OperationState::DataSending)
            ),
            _ => false,
        }
    }

    /// The part sent but not yet confirmed, if any.
    pub fn part_in_flight(&self) -> Option<&PartSnapshot> {
        self.parts
            .iter()
            .find(|p| matches!(p.phase, PartState::Sending | PartState::Unknown))
    }
}
/// Compare-and-swap revision is required for each transition. Remote effects
/// happen only AFTER a successful persistent Begin* transition in a future runner.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationUpdate {
    pub vault_id: VaultId,
    pub operation_id: OperationId,
    pub expected_revision: u64,
    pub change: OperationChange,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OperationChange {
    BeginPreparation,
    DataPrepared {
        staging_path: PathBuf,
        size: u64,
        sha256: Hash256,
        #[serde(default)]
        stored: Option<(u64, Hash256)>,
    },
    BeginDataSend,
    DataPending {
        temporary_message_id: i64,
    },
    DataAmbiguous,
    DataConfirmed {
        chat_id: i64,
        message_id: i64,
    },
    /// A file in parts (#87): the whole file's size and hash, and its parts
    /// in order. `staging_path` is where the parts are staged one at a time.
    PartsPrepared {
        staging_path: PathBuf,
        size: u64,
        sha256: Hash256,
        parts: Vec<PartPlan>,
    },
    /// Durable before the part's document is sent. `index` must be the
    /// operation's next part.
    BeginPartSend {
        index: u16,
        #[serde(default)]
        stored: Option<(u64, Hash256)>,
    },
    PartPending {
        index: u16,
        temporary_message_id: i64,
    },
    PartAmbiguous {
        index: u16,
    },
    /// The part is on the channel; the last one completes the data.
    PartConfirmed {
        index: u16,
        chat_id: i64,
        message_id: i64,
    },
    MetadataReady,
    FreezeEvent {
        bytes: Vec<u8>,
    },
    BeginEventSend,
    EventPending {
        temporary_message_id: i64,
    },
    EventAmbiguous,
    /// The frozen event is surely not on the channel, nor on its way: the
    /// same bytes are sent again.
    ResendEvent,
    EventConfirmed {
        chat_id: i64,
        message_id: i64,
        event_hash: Hash256,
    },
    MarkApplied,
    RetryKnownFailure {
        not_before_ms: i64,
        code: FailureCode,
    },
    ResumeRetry {
        now_ms: i64,
    },
    FailKnown {
        code: FailureCode,
    },
    Cancel,
    /// Telegram is not sending the data of a cancelled operation any more.
    /// The same content may be uploaded again.
    SendStopped,
    /// Telegram was stopped before the data arrived, as the user paused it:
    /// it is sent again later. Until then the content is not held.
    SendHeld,
}
#[derive(Debug, Clone)]
pub struct ProgressUpdate {
    pub vault_id: VaultId,
    pub operation_id: OperationId,
    pub expected_revision: u64,
    pub bytes_done: u64,
}
#[derive(Debug, Clone)]
pub struct OperationSummary {
    pub operation_id: OperationId,
    pub state: OperationState,
    pub revision: u64,
}
#[derive(Debug, Clone)]
pub struct PendingPage {
    pub items: Vec<OperationSummary>,
    pub next: Option<OperationId>,
}
