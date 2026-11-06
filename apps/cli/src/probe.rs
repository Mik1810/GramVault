use clap::{Args, Subcommand};
use gramvault_app::live_session::LiveSession;
use gramvault_app::probe::{ProbeAction, ProbeStore};
use gramvault_platform::credentials;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Args)]
pub struct Connection {
    #[arg(long)]
    dll: PathBuf,
    #[arg(long)]
    env_file: PathBuf,
    #[arg(long)]
    profile_id: Uuid,
    /// Dedicated private directory for synthetic files, receipts and redacted traces.
    #[arg(long)]
    probe_dir: PathBuf,
}

#[derive(Subcommand)]
pub enum Command {
    /// Validate a private channel and current posting rights without sending.
    InspectChannel {
        #[command(flatten)]
        connection: Connection,
        #[arg(long, allow_hyphen_values = true)]
        chat_id: i64,
    },
    /// Generate and send one synthetic document, then download and verify SHA-256.
    UploadProbe {
        #[command(flatten)]
        connection: Connection,
        #[arg(long, allow_hyphen_values = true)]
        chat_id: i64,
        /// Must match chat-id; this command sends a real diagnostic message.
        #[arg(long, allow_hyphen_values = true)]
        confirm_chat_id: i64,
        #[arg(long)]
        operation_id: Option<Uuid>,
        #[arg(long, default_value_t = 65_536)]
        bytes: u64,
        /// Optional TDLib network-hint interruption while the send is still pending.
        #[arg(long, default_value_t = 0)]
        disconnect_ms: u64,
    },
    /// Re-resolve a recorded probe after process restart and verify a fresh download.
    DownloadProbe {
        #[command(flatten)]
        connection: Connection,
        #[arg(long)]
        operation_id: Uuid,
    },
    /// Read one bounded history page without changing the channel.
    HistoryProbe {
        #[command(flatten)]
        connection: Connection,
        #[arg(long, allow_hyphen_values = true)]
        chat_id: i64,
        #[arg(long, default_value_t = 0)]
        before_message_id: i64,
    },
    /// Delete only a verified probe's local TDLib cache; preserve its remote message.
    ClearCacheProbe {
        #[command(flatten)]
        connection: Connection,
        #[arg(long)]
        operation_id: Uuid,
    },
    /// Permanently delete only the exact synthetic message recorded by this probe.
    DeleteProbe {
        #[command(flatten)]
        connection: Connection,
        #[arg(long)]
        operation_id: Uuid,
        #[arg(long, allow_hyphen_values = true)]
        confirm_chat_id: i64,
    },
}

impl Command {
    pub async fn run(self, data_root: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
        let (connection, action) = match self {
            Self::InspectChannel {
                connection,
                chat_id,
            } => (connection, ProbeAction::InspectChannel { chat_id }),
            Self::UploadProbe {
                connection,
                chat_id,
                confirm_chat_id,
                operation_id,
                bytes,
                disconnect_ms,
            } => {
                if chat_id != confirm_chat_id {
                    return Err("Target confirmation does not match chat-id".into());
                }
                (
                    connection,
                    ProbeAction::Upload {
                        chat_id,
                        confirm_chat_id,
                        operation_id: operation_id.unwrap_or_else(Uuid::new_v4),
                        bytes,
                        disconnect_ms,
                    },
                )
            }
            Self::DownloadProbe {
                connection,
                operation_id,
            } => (connection, ProbeAction::Download { operation_id }),
            Self::HistoryProbe {
                connection,
                chat_id,
                before_message_id,
            } => (
                connection,
                ProbeAction::History {
                    chat_id,
                    before_message_id,
                },
            ),
            Self::ClearCacheProbe {
                connection,
                operation_id,
            } => (connection, ProbeAction::ClearCache { operation_id }),
            Self::DeleteProbe {
                connection,
                operation_id,
                confirm_chat_id,
            } => (
                connection,
                ProbeAction::Delete {
                    operation_id,
                    confirm_chat_id,
                },
            ),
        };
        action.validate()?;
        if !data_root.is_absolute()
            || !connection.dll.is_absolute()
            || !connection.env_file.is_absolute()
            || !connection.probe_dir.is_absolute()
            || connection.profile_id.is_nil()
        {
            return Err("Use absolute paths and a nonzero profile ID".into());
        }
        let store = ProbeStore::open(&connection.probe_dir)?;
        let credentials = credentials::read_file(&connection.env_file)?;
        let mut live = LiveSession::open(
            connection.dll,
            &data_root,
            connection.profile_id,
            credentials,
            store.clone(),
        )
        .await?;
        let result = store.execute(&mut live, action).await;
        let closed = live.close().await;
        let report = result?;
        closed?;
        println!("{}", serde_json::to_string(&report)?);
        Ok(())
    }
}
