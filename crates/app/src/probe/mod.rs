//! Explicit diagnostic probes. Their receipts are not the production vault outbox.
mod store;
mod transport;
mod wire;
use crate::live_session::LiveError;
use serde::{Deserialize, Serialize};
pub use store::{ProbePhase, ProbeReceipt, ProbeStore};
use uuid::Uuid;

pub const MAX_PROBE_BYTES: u64 = 8 * 1024 * 1024;

/// Explicit local policy and optional configured remote capacity; never a guessed service limit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeCapabilities {
    pub format_version: u8,
    pub local_probe_max_bytes: u64,
    pub remote_upload_max_bytes: Option<u64>,
}
impl Default for ProbeCapabilities {
    fn default() -> Self {
        Self {
            format_version: 1,
            local_probe_max_bytes: MAX_PROBE_BYTES,
            remote_upload_max_bytes: None,
        }
    }
}
impl ProbeCapabilities {
    pub fn check(&self, bytes: u64) -> Result<(), ProbeError> {
        if self.format_version != 1
            || self.local_probe_max_bytes == 0
            || self.local_probe_max_bytes > MAX_PROBE_BYTES
            || self.remote_upload_max_bytes == Some(0)
        {
            return Err(ProbeError::Invalid);
        }
        if bytes == 0
            || bytes > self.local_probe_max_bytes
            || self
                .remote_upload_max_bytes
                .is_some_and(|limit| bytes > limit)
        {
            return Err(ProbeError::Limit);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error(transparent)]
    Live(#[from] LiveError),
    #[error("probe storage could not be read or committed")]
    Storage,
    #[error("invalid probe parameters or receipt")]
    Invalid,
    #[error("probe size, trace or deadline limit exceeded")]
    Limit,
    #[error("the probe requires an already authenticated account")]
    AuthenticationRequired,
    #[error("a previous probe is unresolved; reconcile it instead of resending")]
    Unresolved,
    #[error("probe message identity or content did not match its receipt")]
    IdentityMismatch,
    #[error("probe file size or SHA-256 mismatch")]
    Integrity,
    #[error("conflicting send confirmations; manual reconciliation required")]
    Conflict,
    #[error("probe {0} outcome is unconfirmed; do not resend it automatically")]
    Unknown(Uuid),
    #[error("this probe file is not a deletable TDLib cache entry")]
    NotCache,
}

impl From<gramvault_telegram::requests::Error> for ProbeError {
    fn from(value: gramvault_telegram::requests::Error) -> Self {
        Self::Live(value.into())
    }
}
impl From<crate::session::SessionError> for ProbeError {
    fn from(value: crate::session::SessionError) -> Self {
        Self::Live(value.into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProbeAction {
    InspectChannel {
        chat_id: i64,
    },
    Upload {
        chat_id: i64,
        confirm_chat_id: i64,
        operation_id: Uuid,
        bytes: u64,
        #[serde(default)]
        disconnect_ms: u64,
    },
    Download {
        operation_id: Uuid,
    },
    History {
        chat_id: i64,
        before_message_id: i64,
    },
    ClearCache {
        operation_id: Uuid,
    },
    Delete {
        operation_id: Uuid,
        confirm_chat_id: i64,
    },
}

impl ProbeAction {
    pub fn validate(&self) -> Result<(), ProbeError> {
        match self {
            Self::InspectChannel { chat_id } | Self::History { chat_id, .. } if *chat_id >= 0 => {
                Err(ProbeError::Invalid)
            }
            Self::Upload {
                chat_id,
                confirm_chat_id,
                operation_id,
                bytes,
                disconnect_ms,
            } if *chat_id >= 0
                || chat_id != confirm_chat_id
                || operation_id.is_nil()
                || *bytes == 0
                || *bytes > MAX_PROBE_BYTES
                || *disconnect_ms > 10_000 =>
            {
                Err(ProbeError::Invalid)
            }
            Self::Download { operation_id }
            | Self::ClearCache { operation_id }
            | Self::Delete { operation_id, .. }
                if operation_id.is_nil() =>
            {
                Err(ProbeError::Invalid)
            }
            Self::History {
                before_message_id, ..
            } if *before_message_id < 0 => Err(ProbeError::Invalid),
            Self::Delete {
                confirm_chat_id, ..
            } if *confirm_chat_id >= 0 => Err(ProbeError::Invalid),
            _ => Ok(()),
        }
    }
}
