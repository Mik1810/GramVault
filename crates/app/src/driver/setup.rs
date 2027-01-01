//! From a channel to an open archive.
use super::*;

/// Looks at the channel without saving the choice and returns the only vault
/// announced by a bootstrap caption. The bootstrap itself is validated later,
/// when the vault is opened and the whole history is read.
///
/// The oldest messages are asked for first: an archive starts there, however
/// long the channel is. The whole history is read only if they do not tell.
async fn discover_vault(live: &mut LiveSession, chat_id: i64) -> Result<ChannelState, UserError> {
    live.select_probe_channel(chat_id, Uuid::new_v4())
        .await
        .map_err(UserError::from)?;
    let mut found = std::collections::BTreeSet::new();
    if let Ok(oldest) = live.inspect_oldest().await {
        found.extend(oldest.candidates.iter().filter_map(|one| one.vault_id));
        let (messages, creations) = (oldest.scanned_messages, oldest.channel_creations);
        // With the creation of the channel, they are its real beginning.
        let occupied = creations == 1 && messages > 1 && oldest.candidates.is_empty();
        if !found.is_empty() || occupied {
            return channel_state(&found, messages, creations);
        }
    }
    let mut before = 0;
    let (mut messages, mut creations) = (0, 0);
    loop {
        let page = live
            .inspect_bootstrap(before)
            .await
            .map_err(UserError::from)?;
        messages += page.scanned_messages;
        creations += page.channel_creations;
        found.extend(
            page.candidates
                .iter()
                .filter_map(|candidate| candidate.vault_id),
        );
        if page.no_earlier_messages_returned {
            break;
        }
        before = page.next_before_message_id;
    }
    channel_state(&found, messages, creations)
}

/// What a channel holds for GramVault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelState {
    /// Exactly one archive announced by a bootstrap caption.
    Archive(Uuid),
    /// Nothing but Telegram's own creation message: a new archive may go here.
    Empty,
    /// Other messages and no archive.
    Occupied,
}

pub(crate) fn channel_state(
    found: &std::collections::BTreeSet<Uuid>,
    messages: usize,
    creations: usize,
) -> Result<ChannelState, UserError> {
    if found.is_empty() {
        return Ok(if messages == creations && creations <= 1 {
            ChannelState::Empty
        } else {
            ChannelState::Occupied
        });
    }
    vault_choice(found).map(ChannelState::Archive)
}

/// Publishes the bootstrap of a new archive in an empty channel owned by the
/// account, then opens its catalog. A publication left unconfirmed by an
/// earlier attempt is reconciled from the history, never sent twice.
pub(super) async fn initialize(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    chat: i64,
    encryption: Option<(ArchiveKey, SecretString)>,
) -> Result<Value, UserError> {
    if let Some(open) = vault.take() {
        open.close(live).await.map_err(UserError::from)?;
    }
    // A retry for the same channel keeps the prospective vault of the first
    // attempt, whose draft and send attempt are recorded locally.
    let previous = live
        .saved_selection()
        .filter(|selection| selection.chat_id == chat)
        .map(|selection| selection.vault_id);
    let genesis = match discover_vault(live, chat).await? {
        ChannelState::Empty => {
            live.select_channel(chat, previous.unwrap_or_else(Uuid::new_v4))
                .await
                .map_err(UserError::from)?;
            let draft = live
                .prepare_archive_bootstrap(data_root, encryption)
                .await
                .map_err(UserError::from)?;
            draft.genesis_hash.to_string()
        }
        ChannelState::Archive(found) if previous == Some(found) => {
            // Our own bootstrap is already there: finish the publication.
            live.select_channel(chat, found)
                .await
                .map_err(UserError::from)?;
            let report = live
                .check_bootstrap(data_root)
                .await
                .map_err(UserError::from)?;
            report
                .genesis_hash
                .ok_or_else(|| UserError::from(CommandError::ChannelHasArchive))?
                .to_string()
        }
        ChannelState::Archive(_) => return Err(UserError::from(CommandError::ChannelHasArchive)),
        ChannelState::Occupied => return Err(UserError::from(CommandError::ChannelNotEmpty)),
    };
    let mut attempts = 0;
    loop {
        match live.publish_bootstrap(data_root, chat, &genesis).await {
            Ok(_) => break,
            Err(crate::live_session::BootstrapError::PublicationPending) if attempts < 10 => {
                attempts += 1;
                live.wait_for_input(tokio::time::sleep(Duration::from_secs(2)))
                    .await
                    .map_err(UserError::from)?;
            }
            Err(crate::live_session::BootstrapError::PublicationPending) => {
                return Err(UserError::from(CommandError::PublicationPending));
            }
            Err(error) => return Err(UserError::from(error)),
        }
    }
    let opened = LiveVault::open(live, data_root)
        .await
        .map_err(UserError::from)?;
    let status = opened.status(live).await.map_err(UserError::from);
    *vault = Some(opened);
    Ok(json!({ "opened": true, "created": true, "vault": status? }))
}

/// Exactly one vault per channel can be started without asking.
pub(crate) fn vault_choice(found: &std::collections::BTreeSet<Uuid>) -> Result<Uuid, UserError> {
    let mut ids = found.iter();
    match (ids.next(), ids.next()) {
        (Some(id), None) => Ok(*id),
        (None, _) => Err(UserError::from(CommandError::NoVaultInChannel)),
        (Some(_), Some(_)) => Err(UserError::from(CommandError::ManyVaults)),
    }
}

/// How long a start waits without any network before giving up.
const CONNECT_WAIT: Duration = Duration::from_secs(60);
/// How long a start waits while TDLib connects or catches up with updates,
/// which after a long pause or many busy channels can take minutes.
const SYNC_WAIT: Duration = Duration::from_secs(5 * 60);

/// Channel requests need a ready connection; right after launch TDLib is
/// often still connecting or updating, so wait instead of failing.
pub(super) async fn connected(live: &mut LiveSession) -> Result<(), UserError> {
    let started = Instant::now();
    let mut no_network = None::<Instant>;
    loop {
        let connection = live.session().connection();
        if connection == crate::session::Connection::Ready {
            return Ok(());
        }
        // Only a lasting lack of network is reported as offline.
        if connection == crate::session::Connection::WaitingForNetwork {
            if no_network.get_or_insert_with(Instant::now).elapsed() > CONNECT_WAIT {
                return Err(UserError::from(CommandError::Offline));
            }
        } else {
            no_network = None;
        }
        if started.elapsed() > SYNC_WAIT {
            return Err(UserError::from(CommandError::StillSyncing));
        }
        live.wait_for_input(tokio::time::sleep(Duration::from_millis(250)))
            .await
            .map_err(UserError::from)?;
    }
}

pub(super) async fn start(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    chat_id: Option<i64>,
) -> Result<Value, UserError> {
    connected(live).await?;
    if let Some(open) = vault.take() {
        open.close(live).await.map_err(UserError::from)?;
    }
    let (chat, vault_id) = match chat_id {
        Some(chat) => match discover_vault(live, chat).await? {
            ChannelState::Archive(id) => (chat, id),
            // An empty channel may become an archive, on explicit request.
            ChannelState::Empty => {
                return Ok(json!({ "opened": false, "empty_channel": { "chat_id": chat } }));
            }
            ChannelState::Occupied => return Err(UserError::from(CommandError::NoVaultInChannel)),
        },
        None => live
            .saved_selection()
            .map(|selection| (selection.chat_id, selection.vault_id))
            .ok_or_else(|| UserError::from(CommandError::NoSavedChannel))?,
    };
    live.select_channel(chat, vault_id)
        .await
        .map_err(UserError::from)?;
    if let Some(selection) = live.saved_selection()
        && crate::bootstrap::pending_encrypted_publication(data_root, selection)
    {
        return initialize(live, data_root, vault, chat, None).await;
    }
    match LiveVault::open(live, data_root).await {
        Ok(opened) => {
            let status = opened.status(live).await.map_err(UserError::from);
            *vault = Some(opened);
            Ok(json!({ "opened": true, "vault": status? }))
        }
        // No catalog on this PC: adopting rebuilds it from the channel and
        // stays an explicit step, confirmed with the bootstrap's genesis.
        Err(
            error @ (crate::vault::VaultError::Bootstrap(
                crate::live_session::BootstrapError::NoLocalCatalog,
            )
            | crate::vault::VaultError::Catalog(gramvault_catalog::CatalogError::Locked)),
        ) => {
            let report = live
                .check_bootstrap(data_root)
                .await
                .map_err(UserError::from)?;
            if report.encrypted {
                return Ok(json!({
                    "opened": false,
                    "needs_unlock": {
                        "chat_id": chat,
                        "genesis_hash": report.genesis_hash.map(|hash| hash.to_string()),
                        "rebuild": matches!(error, crate::vault::VaultError::Bootstrap(_)),
                    },
                }));
            }
            Ok(json!({
                "opened": false,
                "needs_adopt": {
                    "chat_id": chat,
                    "genesis_hash": report.genesis_hash.map(|hash| hash.to_string()),
                },
            }))
        }
        Err(error) => Err(UserError::from(error)),
    }
}
