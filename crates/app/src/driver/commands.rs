//! One command, from its arrival to its reply. Downloads, exports, checkpoints
//! and archive checks are only begun here and go on in the loop; the others
//! hold it until they are over.
use super::*;
use crate::vault::ExportJob;

/// The nodes an edit applies to: `node`, the selected `nodes`, or both,
/// each once and in order.
pub(super) fn selection(
    node: Option<NodeId>,
    nodes: Vec<NodeId>,
) -> Result<Vec<NodeId>, UserError> {
    let mut seen = std::collections::HashSet::new();
    let all: Vec<NodeId> = node
        .into_iter()
        .chain(nodes)
        .filter(|id| seen.insert(*id))
        .collect();
    if all.is_empty() {
        return Err(CommandError::NoSelection.into());
    }
    Ok(all)
}

/// What the loop knew when the command came.
#[derive(Clone, Copy)]
pub(super) struct Turn {
    pub(super) challenge: Challenge,
    pub(super) task: Option<&'static str>,
    /// Files are being fetched for the File Explorer folder.
    pub(super) hydrating: bool,
}

/// Some when the session ends with it.
pub(super) async fn serve<I>(
    live: &mut LiveSession,
    data_root: &Path,
    ongoing: &mut Ongoing<I>,
    sink: &mut dyn DriverSink<I>,
    turn: Turn,
    (id, command): (I, Command),
) -> Option<Exit> {
    let Ongoing {
        vault,
        checkpoints,
        checks,
        watching,
        reads,
        downloads,
        saved,
        allowed,
        auto_saved,
        work,
        shown,
        ..
    } = ongoing;
    let label = command.label();
    if let Err(error) = command.validate() {
        sink.finished(id, label, Err(UserError::from(error)));
        return None;
    }
    // Offline, nothing is queued: an edit would only wait for the network
    // while the UI showed it as done.
    if command.needs_connection() && offline(live.session().connection()) {
        sink.finished(id, label, Err(UserError::from(CommandError::Offline)));
        return None;
    }
    if let Some(error) = command.kept_out(*allowed) {
        sink.finished(id, label, Err(UserError::from(error)));
        return None;
    }
    // The messages of an archive are its own files, in pieces or encrypted.
    let archive = live.saved_selection().map(|selection| selection.chat_id);
    if let Some(Some(chat)) = command.reads_chat()
        && archive == Some(chat)
    {
        sink.finished(id, label, Err(UserError::from(CommandError::NotAsked)));
        return None;
    }
    // Another archive or the end of the session: what goes on in this one is
    // given up.
    if command.leaves_archive() {
        watching.close(live).await;
        checks.end(live, vault.as_ref()).await;
        let changed = UserError::from(CommandError::VaultChanged);
        checkpoints.give_up(vault.as_ref(), sink, changed).await;
    }
    match command {
        Command::Close => {
            sink.finished(id, label, Ok(Value::Null));
            return Some(Exit::Close);
        }
        Command::Logout => {
            sink.finished(id, label, Ok(Value::Null));
            return Some(Exit::Logout);
        }
        Command::SignInPhone { generation } => {
            let challenge = turn.challenge;
            let refused = if generation != challenge.generation {
                Some(CommandError::StaleChallenge)
            } else if challenge.kind != AuthKind::OtherDeviceConfirmation {
                Some(CommandError::NotAsked)
            } else {
                None
            };
            if let Some(error) = refused {
                sink.finished(id, label, Err(UserError::from(error)));
                return None;
            }
            sink.finished(id, label, Ok(Value::Null));
            return Some(Exit::SignInAgain);
        }
        Command::AutoCheckpoint { every, prune } => {
            checkpoints.auto.set(every);
            checkpoints.auto.set_prune(prune);
            // Turned off: the one it started stops too.
            if every == 0 && !checkpoints.asked_for() {
                let nobody = UserError::from(CommandError::VaultChanged);
                checkpoints.give_up(vault.as_ref(), sink, nobody).await;
            }
            sink.finished(id, label, Ok(json!({ "every": every, "prune": prune })));
        }
        Command::AutoCheck { days } => {
            checks.auto.set(days);
            if days == 0 && checks.automatic() {
                checks.end(live, vault.as_ref()).await;
            }
            sink.finished(id, label, Ok(json!({ "days": days })));
        }
        Command::StartCheck { scope } => {
            let Some(open) = vault.as_ref() else {
                sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                return None;
            };
            // What the user asks for now replaces one going on.
            checks.end(live, Some(open)).await;
            match open.begin_archive_check(scope) {
                Ok(job) => {
                    checks.begin(job, false);
                    sink.finished(id, label, Ok(Value::Null));
                }
                Err(error) => sink.finished(id, label, Err(UserError::from(error))),
            }
        }
        Command::StopCheck => {
            if !checks.idle() {
                // Not started again by itself a minute later.
                checks.auto.stopped(Instant::now());
                checks.end(live, vault.as_ref()).await;
            }
            sink.finished(id, label, Ok(Value::Null));
        }
        // Published a document at a time like the automatic one, and
        // answered when it is complete.
        Command::CreateCheckpoint => {
            let id = checkpoints.join(id)?;
            let Some(open) = vault.as_ref() else {
                sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                return None;
            };
            // An automatic one is replaced: this state is the newer one.
            let nobody = UserError::from(CommandError::VaultChanged);
            checkpoints.give_up(Some(open), sink, nobody).await;
            match open.begin_checkpoint(live).await {
                Ok(job) => checkpoints.begin(job, vec![id]),
                Err(error) => sink.finished(id, label, Err(UserError::from(error))),
            }
        }
        Command::OpenStream { vault_id, node } => {
            watching.close(live).await;
            let Some(open) = vault.as_ref().filter(|open| open.vault() == vault_id) else {
                sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                return None;
            };
            // Waiting for the connection would hold every other command.
            if live.session().destination().is_err()
                && live.session().connection() != crate::session::Connection::Ready
            {
                sink.finished(id, label, Err(UserError::from(CommandError::Offline)));
                return None;
            }
            let outcome = open.open_stream(live, node).await.map(|(stream, name)| {
                let token = watching.player.offer(stream.reader(), &name);
                watching.open = Some(stream);
                json!({ "token": token })
            });
            sink.finished(id, label, outcome.map_err(UserError::from));
        }
        Command::OpenPictures { vault_id, files } => {
            let outcome = match (vault.as_ref(), sink.pictures()) {
                (Some(open), Some(pictures)) if open.vault() == vault_id => {
                    open.open_pictures(live, &pictures, &files).await;
                    Ok(Value::Null)
                }
                _ => Err(UserError::from(CommandError::NoVault)),
            };
            sink.finished(id, label, outcome);
        }
        Command::LeftOut => {
            let outcome = match vault.as_ref() {
                Some(open) => open.left_out().await.map_err(UserError::from),
                None => Err(UserError::from(CommandError::NoVault)),
            };
            let outcome = outcome.map(|(list, files)| {
                if let Some(shown) = sink.left_out_files() {
                    shown.set(files);
                }
                list
            });
            sink.finished(id, label, outcome);
        }
        Command::ReadSaved { .. } | Command::ReadChats { .. } => {
            let (source, on) = match command {
                Command::ReadSaved { on, auto } => {
                    allowed.saved = Some(on);
                    *auto_saved = auto.filter(|_| on);
                    (Source::SavedMessages, on)
                }
                Command::ReadChats { on } => {
                    allowed.chats = Some(on);
                    (Source::Chats, on)
                }
                _ => unreachable!("only these two come here"),
            };
            let mut outcome = Ok(Value::Null);
            if let (Some(open), Some(import)) = (vault.as_ref(), saved.as_mut())
                && import.refused(source, !on)
            {
                let before = live.leave_when_offline(true);
                let done = open.refuse_saved(live, import, source).await;
                live.leave_when_offline(before);
                // Tried again beside the other commands.
                outcome = done.map(|()| Value::Null).map_err(UserError::from);
                *work = Work::of(vault.as_ref()).await;
                sink.catalog_changed();
            }
            sink.finished(id, label, outcome);
        }
        Command::OpenSavedPictures { chat, messages } => {
            let outcome = match (live.session().account_id(), sink.saved_pictures()) {
                (Some(account), Some(pictures)) => {
                    pictures.open_saved(live, chat.unwrap_or(account), messages);
                    Ok(Value::Null)
                }
                _ => Err(UserError::from(CommandError::NoVault)),
            };
            sink.finished(id, label, outcome);
        }
        Command::OpenChatPhotos { chats } => {
            if let Some(photos) = sink.chat_photos() {
                photos.open_photos(live, &chats);
            }
            sink.finished(id, label, Ok(Value::Null));
        }
        Command::CloseStream { token } => {
            if watching.player.is(&token) {
                watching.close(live).await;
            }
            sink.finished(id, label, Ok(Value::Null));
        }
        Command::DownloadFile { node, destination } | Command::OpenFile { node, destination } => {
            let open = label == "open_file";
            let Some(destination) = destination.or_else(downloads_dir) else {
                sink.finished(id, label, Err(UserError::from(CommandError::NoDownloads)));
                return None;
            };
            let job = Job::Download {
                node,
                destination,
                open,
                copy_check: CopyCheck::default(),
            };
            let read = Read::new(live, Some(id), label, job);
            reads.begin(live, vault.as_ref(), read, sink).await;
        }
        Command::ExportVault { destination } => {
            let job = Job::Export(Box::new(ExportJob::new(destination)));
            let read = Read::new(live, Some(id), label, job);
            reads.begin(live, vault.as_ref(), read, sink).await;
        }
        Command::ImportPaths { paths, parent } => {
            let Some(open) = vault.as_ref() else {
                sink.finished(id, label, Err(UserError::from(CommandError::NoVault)));
                return None;
            };
            let job = Job::Import(Box::new(open.begin_import(paths, parent)));
            let read = Read::new(live, Some(id), label, job);
            reads.begin(live, vault.as_ref(), read, sink).await;
            *work = Work::of(vault.as_ref()).await;
        }
        Command::CancelImport { import } => {
            let cancelled = match vault.as_ref() {
                Some(open) => reads.cancel_import(open, import).await,
                None => Ok(false),
            };
            let cancelled = cancelled.map(|cancelled| json!({ "cancelled": cancelled }));
            sink.finished(id, label, cancelled.map_err(UserError::from));
        }
        Command::SavedFiles { .. }
        | Command::StartSaved { .. }
        | Command::PauseSaved { .. }
        | Command::CancelSaved { .. }
        | Command::NewSaved { .. }
        | Command::SavedStatus => {
            let changes = command.changes_catalog();
            let outcome = match (vault.as_ref(), saved.as_mut()) {
                (Some(open), Some(import)) => {
                    // Reads only, but for what is noted here.
                    let before = live.leave_when_offline(true);
                    let outcome = saved_command(live, open, import, command).await;
                    live.leave_when_offline(before);
                    outcome
                }
                _ => Err(UserError::from(CommandError::NoVault)),
            };
            let changed = changes && outcome.is_ok();
            *work = Work::of(vault.as_ref()).await;
            sink.finished(id, label, outcome);
            if changed {
                sink.catalog_changed();
            }
        }
        Command::Exports => {
            let of = vault.as_ref().map(LiveVault::vault);
            let listing = json!({ "vault_id": of, "exports": reads.exports() });
            sink.finished(id, label, Ok(listing));
        }
        Command::CancelExport { export } => {
            let cancelled = match vault.as_ref() {
                Some(open) => {
                    let player = watching.open.as_ref();
                    reads
                        .cancel_export(live, open, export, turn.hydrating, player, sink)
                        .await
                }
                None => Ok(false),
            };
            let cancelled = cancelled.map(|cancelled| json!({ "cancelled": cancelled }));
            sink.finished(id, label, cancelled.map_err(UserError::from));
        }
        command => {
            let mut busy = Snapshot::of(
                live,
                turn.challenge,
                vault.as_ref(),
                Some(label),
                *work,
                turn.task,
            );
            busy.checkpointing = checkpoints.asked_for();
            busy.check = checks.state(live);
            busy.saved = saved.as_ref().and_then(SavedImport::progress);
            busy.reading = reads.imports();
            busy.saved_new = saved.as_ref().and_then(SavedImport::unnamed);
            sink.state(&busy);
            *shown = Some(busy);
            // Reads belong to the open vault: a vault change ends them.
            let reopens = matches!(
                command,
                Command::Start { .. }
                    | Command::CreateArchive { .. }
                    | Command::InitializeChannel { .. }
                    | Command::SelectChannel { .. }
                    | Command::OpenVault
                    | Command::AdoptVault { .. }
                    | Command::RealignVault { .. }
                    | Command::UnlockArchive { .. }
            );
            if reopens {
                *downloads = DownloadRunner::default();
                // Its bar too: the download goes on when the vault is back.
                live.set_download_frame(None);
                live.end_upload_frames();
                reads.end(sink).await;
                if let Some(mut import) = saved.take() {
                    import.stop(live).await;
                }
            }
            let changes = command.changes_catalog();
            let realigning = match &command {
                Command::RealignVault { vault_id, .. } => Some(*vault_id),
                _ => None,
            };
            if realigning.is_some() {
                sink.rebuilding(realigning);
            }
            // Another reader may be fetching what a cancelled download was.
            let shared = !reads.is_empty() || turn.hydrating;
            let player = watching.open.as_ref();
            let outcome = execute(
                live,
                data_root,
                vault,
                turn.challenge,
                command,
                shared,
                player,
            )
            .await;
            if realigning.is_some() {
                sink.rebuilding(None);
                if outcome.is_ok() {
                    checkpoints.auto.after_realign();
                }
            }
            if let Some(open) = vault.as_ref() {
                open.in_background();
                if reopens {
                    reads.resume(live, open.noted_exports());
                    if realigning.is_some() && outcome.is_ok() {
                        open.forget_imports();
                    }
                    reads.resume_imports(live, open.noted_imports());
                    let mut import = open.saved_import(live).await;
                    if realigning.is_some() && outcome.is_ok() {
                        import.forget_queue();
                    }
                    *saved = Some(import);
                }
            }
            let changed = changes && outcome.is_ok();
            *work = Work::of(vault.as_ref()).await;
            sink.finished(id, label, outcome);
            if changed {
                sink.catalog_changed();
            }
        }
    }
    None
}

async fn saved_command(
    live: &mut LiveSession,
    open: &LiveVault,
    import: &mut SavedImport,
    command: Command,
) -> Result<Value, UserError> {
    // Said of another archive, open until a moment ago.
    if let Command::StartSaved { vault_id, .. }
    | Command::PauseSaved { vault_id, .. }
    | Command::CancelSaved { vault_id }
    | Command::NewSaved { vault_id } = &command
        && *vault_id != open.vault()
    {
        return Err(CommandError::VaultChanged.into());
    }
    let done = match command {
        Command::SavedFiles {
            chat,
            wanted,
            before,
        } => open.saved_files(live, import, chat, wanted, before).await,
        Command::StartSaved {
            chat,
            parent,
            own,
            auto,
            files,
            ..
        } => {
            let start = open.start_saved(import, chat, files, parent, &own, auto);
            start.await
        }
        Command::PauseSaved { paused, .. } => {
            let done = open.pause_saved(live, import, paused).await;
            done.map(|()| Value::Null)
        }
        Command::CancelSaved { .. } => {
            let done = open.cancel_saved(live, import, None).await;
            done.map(|()| Value::Null)
        }
        command => {
            let mut view = match command {
                Command::NewSaved { .. } => import.new_files(),
                _ => import.view(),
            };
            view["vault_id"] = json!(open.vault());
            Ok(view)
        }
    };
    done.map_err(UserError::from)
}

async fn execute(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    challenge: Challenge,
    command: Command,
    shared: bool,
    player: Option<&OpenStream>,
) -> Result<Value, UserError> {
    match command {
        Command::Answer { generation, value } => {
            let input = auth_input(challenge, generation, value).map_err(UserError::from)?;
            live.answer(challenge, input)
                .await
                .map_err(UserError::from)?;
            Ok(Value::Null)
        }
        Command::SignInQr { generation } => {
            if generation != challenge.generation {
                return Err(UserError::from(CommandError::StaleChallenge));
            }
            if challenge.kind != AuthKind::Phone {
                return Err(UserError::from(CommandError::NotAsked));
            }
            live.answer(challenge, AuthInput::QrCode)
                .await
                .map_err(UserError::from)?;
            Ok(Value::Null)
        }
        Command::ListChannels { offset, limit } => {
            connected(live).await?;
            live.load_chats().await.map_err(UserError::from)?;
            let page = live.channel_page(offset, limit).map_err(UserError::from)?;
            // The titles name the archive folders in File Explorer (#52),
            // also offline later. Best effort: a failure changes nothing here.
            if let Some(account) = live.session().account_id() {
                let titles: Vec<(i64, String)> = page
                    .iter()
                    .map(|channel| (channel.chat_id, channel.title.clone()))
                    .collect();
                if let Err(error) = crate::mirror::remember_names(data_root, account, &titles) {
                    tracing::warn!(event = "mirror_names_failed", error = %error);
                }
            }
            let channels = page
                .into_iter()
                .map(|channel| {
                    json!({
                        "chat_id": channel.chat_id,
                        "title": channel.title,
                        "color": channel.color,
                        "last_message": channel.last_message,
                        "photo": channel.photo.map(|photo| json!({"blurred": photo.blurred})),
                    })
                })
                .collect::<Vec<_>>();
            Ok(
                json!({"channels": channels, "complete": live.channels_complete(), "not_owned": live.channels_not_owned()}),
            )
        }
        Command::ListChats => {
            live.load_chats().await.map_err(UserError::from)?;
            let account = live.session().account_id();
            let mut kept_out: std::collections::HashSet<i64> = account.into_iter().collect();
            kept_out.extend(live.saved_selection().map(|selection| selection.chat_id));
            if let Some(account) = account {
                let archives = crate::mirror::archives(data_root, account);
                let archives = archives.map_err(|error| {
                    tracing::warn!(event = "archives_not_listed", error = %error);
                });
                let archives = archives.unwrap_or_default().into_iter();
                kept_out.extend(archives.map(|archive| archive.chat_id));
            }
            let mut chats = live.chats();
            chats.retain(|chat| !kept_out.contains(&chat.chat_id));
            Ok(json!({ "chats": chats }))
        }
        Command::SelectChannel { chat_id, vault_id } => {
            if let Some(open) = vault.take() {
                open.close(live).await.map_err(UserError::from)?;
            }
            live.select_channel(chat_id, vault_id)
                .await
                .map_err(UserError::from)?;
            Ok(Value::Null)
        }
        Command::Start { chat_id } => start(live, data_root, vault, chat_id).await,
        Command::CreateArchive {
            title,
            description,
            encryption,
        } => {
            let encryption = encryption
                .map(ArchiveEncryption::into_key_and_password)
                .transpose()
                .map_err(UserError::from)?;
            connected(live).await?;
            let description = description
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or(DEFAULT_DESCRIPTION);
            let chat = live
                .create_channel(title.trim(), description)
                .await
                .map_err(UserError::from)?;
            initialize(live, data_root, vault, chat, encryption).await
        }
        Command::InitializeChannel { chat_id } => {
            connected(live).await?;
            initialize(live, data_root, vault, chat_id, None).await
        }
        Command::RealignVault { vault_id, queued } => {
            let open = vault
                .take()
                .ok_or_else(|| UserError::from(CommandError::NoVault))?;
            if open.vault().as_uuid() != vault_id {
                *vault = Some(open);
                return Err(UserError::from(CommandError::VaultChanged));
            }
            match LiveVault::realign(open, live, data_root, queued).await {
                Ok((opened, mut report)) => {
                    let status = opened.status(live).await.map_err(UserError::from);
                    *vault = Some(opened);
                    report["vault"] = status?;
                    Ok(report)
                }
                Err((kept, error)) => {
                    *vault = match kept {
                        Some(open) => Some(*open),
                        // Closed for the rebuild: open again what is on disk.
                        None => LiveVault::open(live, data_root).await.ok(),
                    };
                    Err(UserError::from(error))
                }
            }
        }
        Command::OpenVault | Command::AdoptVault { .. } | Command::UnlockArchive { .. } => {
            if let Some(open) = vault.take() {
                open.close(live).await.map_err(UserError::from)?;
            }
            let (opened, mut report) = match command {
                Command::AdoptVault {
                    confirm_chat_id,
                    genesis_hash,
                } => LiveVault::adopt(live, data_root, confirm_chat_id, genesis_hash.trim())
                    .await
                    .map(|(opened, report)| (opened, json!({"restore": report}))),
                Command::UnlockArchive {
                    confirm_chat_id,
                    genesis_hash,
                    previous_writer_stopped,
                    recovery_key,
                    value,
                } => {
                    use crate::bootstrap::UnlockCredential;
                    let credential = if recovery_key {
                        UnlockCredential::RecoveryKey(value)
                    } else {
                        UnlockCredential::Password(value)
                    };
                    LiveVault::unlock(
                        live,
                        data_root,
                        confirm_chat_id,
                        &genesis_hash,
                        credential,
                        previous_writer_stopped,
                    )
                    .await
                    .map(|opened| (opened, json!({ "opened": true })))
                }
                _ => LiveVault::open(live, data_root)
                    .await
                    .map(|opened| (opened, json!({}))),
            }
            .map_err(UserError::from)?;
            let status = opened.status(live).await.map_err(UserError::from);
            *vault = Some(opened);
            report["vault"] = status?;
            Ok(report)
        }
        command => {
            let open = vault
                .as_ref()
                .ok_or_else(|| UserError::from(CommandError::NoVault))?;
            match command {
                Command::VaultStatus => open.status(live).await,
                Command::ChangeArchivePassword {
                    confirm_vault_id,
                    password,
                } => open.change_password(live, confirm_vault_id, password).await,
                Command::Transfers => open.transfers(live).await,
                Command::ApplyLeftOut {
                    vault_id,
                    operations,
                } => {
                    if open.vault().as_uuid() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    open.apply_left_out(&operations).await
                }
                Command::QueueDownloads {
                    vault_id,
                    nodes,
                    destination,
                } => {
                    if open.vault() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    let destination = destination
                        .or_else(downloads_dir)
                        .ok_or_else(|| UserError::from(CommandError::NoDownloads))?;
                    open.enqueue_downloads(nodes, destination).await
                }
                Command::DownloadVersion {
                    vault_id,
                    node,
                    version,
                    label,
                    destination,
                } => {
                    if open.vault() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    let destination = destination
                        .or_else(downloads_dir)
                        .ok_or_else(|| UserError::from(CommandError::NoDownloads))?;
                    open.enqueue_version(node, version, &label, destination)
                        .await
                }
                Command::CancelDownload { job } => {
                    open.cancel_download(live, job, shared, player).await
                }
                Command::RetryOperation { operation } => open.retry_operation(operation).await,
                Command::CancelOperation { operation } => {
                    open.cancel_operation(live, operation).await
                }
                Command::DrainUploads => open.drain_uploads(live).await,
                Command::ImportFolder { source, parent } => {
                    open.import_folder(live, &source, parent).await
                }
                Command::CreateFolder { parent, name } => open.create_folder(parent, &name).await,
                Command::Rename { node, name } => open.rename(node, &name).await,
                Command::RestoreVersion {
                    vault_id,
                    node,
                    version,
                    seen,
                    added,
                } => {
                    if open.vault().as_uuid() != vault_id {
                        return Err(UserError::from(CommandError::VaultChanged));
                    }
                    open.restore_version(node, version, seen, added).await
                }
                Command::Move {
                    node,
                    nodes,
                    parent,
                } => {
                    open.edit_many(Batch::Move(parent), &selection(node, nodes)?)
                        .await
                }
                Command::Trash { node, nodes } => {
                    open.edit_many(Batch::Trash, &selection(node, nodes)?).await
                }
                Command::Purge {
                    nodes,
                    delete_remote,
                } => open.purge(nodes, delete_remote).await,
                Command::Restore { node, nodes } => {
                    open.edit_many(Batch::Restore, &selection(node, nodes)?)
                        .await
                }
                Command::CacheUsage => open.cache_usage(live).await,
                Command::FreeSpace => match open.trim_tdlib_cache(live, 0).await {
                    Ok(_) => open.cache_usage(live).await,
                    Err(error) => Err(error),
                },
                Command::UploadVersion { node, source } => open.upload_version(node, &source).await,
                // The window may have switched archive since the preview.
                Command::SyncStep { vault_id, .. } | Command::SyncStop { vault_id, .. }
                    if open.vault().as_uuid() != vault_id =>
                {
                    return Err(UserError::from(CommandError::Confirmation));
                }
                Command::SyncStep { block, .. } => open.sync_step(&block).await,
                Command::SyncStop { operations, .. } => open.sync_stop(&operations).await,
                Command::CheckpointStatus => open.checkpoint_status().await,
                Command::VerifyRestore => open.verify_restore(live).await,
                Command::CheckCatalog => open.check_catalog().await,
                Command::StorageSpace => open.storage_space().await,
                Command::CheckStatus => open.check_status().await,
                Command::Reconcile { copy_checks } => {
                    open.reconcile(live, copy_checks, "command", true).await
                }
                _ => return Err(UserError::from(CommandError::NotAsked)),
            }
            .map_err(UserError::from)
        }
    }
}

/// The user's Downloads folder, where a single download goes by default.
pub fn downloads_dir() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    if let Some(path) = dirs.download_dir().filter(|path| path.is_absolute()) {
        return Some(path.to_path_buf());
    }
    // Linux names it in xdg-user-dirs, which a minimal install or WSL lacks:
    // then ~/Downloads, as desktops call it, created on first use.
    #[cfg(target_os = "linux")]
    {
        let path = dirs.home_dir().join("Downloads");
        if path.is_absolute() && std::fs::create_dir_all(&path).is_ok() {
            return Some(path);
        }
    }
    None
}
