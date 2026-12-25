use gramvault_app::live_session::LiveSession;
use gramvault_app::probe::{ProbeAction, ProbeStore};
use gramvault_app::vault::LiveVault;
use gramvault_platform::credentials;
use gramvault_telegram::auth::{AuthInput, AuthKind, Challenge};
use gramvault_telegram::requests::Error;
use gramvault_telegram::updates::{Observation, ObservationKind, ObservationSink};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Authentication diagnostics do not run file-transfer jobs.
// Persist only redacted observation types for this explicit diagnostic mode.
struct AuthDiagnosticSink {
    file: std::fs::File,
    bytes_written: u64,
}
impl ObservationSink for AuthDiagnosticSink {
    fn commit(&mut self, observation: &Observation) -> std::result::Result<(), Error> {
        let kind = match &observation.kind {
            ObservationKind::Update(kind) => kind.as_str(),
            ObservationKind::LateResponse(_) => "late_response",
            ObservationKind::MalformedEnvelope => "malformed",
            ObservationKind::ForeignClient(_) => "foreign_client",
        };
        let row = format!("{}\n", json!({"sequence":observation.sequence,"type":kind}));
        if self.bytes_written + row.len() as u64 > 1024 * 1024 {
            self.file
                .set_len(0)
                .map_err(|_| Error::ObservationNotCommitted)?;
            self.file
                .seek(SeekFrom::Start(0))
                .map_err(|_| Error::ObservationNotCommitted)?;
            self.bytes_written = 0;
        }
        self.file
            .write_all(row.as_bytes())
            .map_err(|_| Error::ObservationNotCommitted)?;
        self.bytes_written += row.len() as u64;
        self.file
            .sync_data()
            .map_err(|_| Error::ObservationNotCommitted)
    }
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
enum LocalCommand {
    Phone {
        generation: u64,
        value: String,
    },
    Code {
        generation: u64,
        value: String,
    },
    Password {
        generation: u64,
        value: String,
    },
    EmailAddress {
        generation: u64,
        value: String,
    },
    EmailCode {
        generation: u64,
        value: String,
    },
    ListChannels {
        offset: usize,
        limit: usize,
    },
    SelectChannel {
        chat_id: i64,
        vault_id: Uuid,
    },
    InspectBootstrap {
        #[serde(default)]
        before_message_id: i64,
    },
    CheckBootstrap,
    PrepareBootstrap,
    PublishBootstrap {
        confirm_chat_id: i64,
        genesis_hash: String,
    },
    Probe {
        action: ProbeAction,
    },
    /// Reopens the local catalog of the selected vault.
    OpenVault,
    /// Takes over the selected vault on this installation, rebuilding the
    /// catalog from the channel; the previous writer must be stopped.
    AdoptVault {
        confirm_chat_id: i64,
        genesis_hash: String,
    },
    VaultStatus,
    /// Completes operations already queued (e.g. after an interrupted import).
    DrainUploads,
    /// Imports a local folder (absolute path) into the vault root.
    ImportFolder {
        source: PathBuf,
    },
    /// Exports the whole vault into a new folder inside `destination`.
    ExportVault {
        destination: PathBuf,
    },
    CreateCheckpoint,
    /// Newest complete checkpoint, changes since and superseded ones; local.
    CheckpointStatus,
    /// Deletes superseded checkpoints from the channel, keeping two (#65).
    PruneCheckpoints,
    VerifyRestore,
    Reconcile {
        #[serde(default = "default_copy_checks")]
        copy_checks: u64,
    },
    Close,
    Logout,
}

fn default_copy_checks() -> u64 {
    20
}

fn read_local_command(directory: &Path) -> Result<Option<LocalCommand>> {
    let path = directory.join("request.json");
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Impossibile leggere l'input locale".into()),
    };
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err("Input locale troppo grande".into());
    }
    let command: LocalCommand =
        serde_json::from_slice(&bytes).map_err(|_| "Formato input locale non valido")?;
    match &command {
        LocalCommand::Probe { action } => {
            action
                .validate()
                .map_err(|_| "Parametri della probe non validi")?;
        }
        LocalCommand::ListChannels { limit, .. } if *limit == 0 || *limit > 1000 => {
            return Err("La pagina deve contenere da 1 a 1000 elementi".into());
        }
        LocalCommand::SelectChannel { chat_id, vault_id } if *chat_id >= 0 || vault_id.is_nil() => {
            return Err("Selezione del canale non valida".into());
        }
        LocalCommand::InspectBootstrap { before_message_id } if *before_message_id < 0 => {
            return Err("Cursore history non valido".into());
        }
        LocalCommand::ImportFolder { source: path }
        | LocalCommand::ExportVault { destination: path }
            if !path.is_absolute() =>
        {
            return Err("Usa un percorso assoluto".into());
        }
        LocalCommand::Reconcile { copy_checks } if *copy_checks > 10_000 => {
            return Err("Controlli delle copie fuori limite".into());
        }
        _ => {}
    }
    std::fs::remove_file(path).map_err(|_| "Impossibile rimuovere l'input riservato già letto")?;
    Ok(Some(command))
}

fn status(directory: &Path, value: &Value) -> Result<()> {
    let mut value = value.clone();
    value["protocol"] = json!("gramvault-local-auth-v1");
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec(&value)?)?;
    file.as_file().sync_all()?;
    file.persist(directory.join("status.json"))?;
    Ok(())
}

fn input(command: LocalCommand, current: Challenge) -> Result<AuthInput> {
    let (generation, input) = match command {
        LocalCommand::Phone { generation, value } => (generation, AuthInput::Phone(value)),
        LocalCommand::Code { generation, value } => (generation, AuthInput::Code(value)),
        LocalCommand::Password { generation, value } => (generation, AuthInput::Password(value)),
        LocalCommand::EmailAddress { generation, value } => {
            (generation, AuthInput::EmailAddress(value))
        }
        LocalCommand::EmailCode { generation, value } => (generation, AuthInput::EmailCode(value)),
        _ => return Err("Comando non valido per l'autenticazione".into()),
    };
    if generation != current.generation {
        return Err("Lo stato è cambiato: aggiorna il tipo di input richiesto".into());
    }
    Ok(input)
}

async fn terminal_input(challenge: Challenge) -> Result<LocalCommand> {
    let prompt = match challenge.kind {
        AuthKind::Phone => "Numero di telefono internazionale (+...): ",
        AuthKind::Code => "Codice ricevuto con il metodo indicato da Telegram: ",
        AuthKind::Password => "Password di verifica in due passaggi: ",
        AuthKind::EmailAddress => "Indirizzo email richiesto da Telegram: ",
        AuthKind::EmailCode => "Codice ricevuto per email: ",
        _ => return Err(
            "Questo metodo richiede un frontend aggiuntivo; nessuna operazione automatica eseguita"
                .into(),
        ),
    };
    let value = tokio::task::spawn_blocking(move || rpassword::prompt_password(prompt))
        .await
        .map_err(|_| "Lettura input interrotta")?
        .map_err(|_| "Input riservato non disponibile")?;
    let generation = challenge.generation;
    Ok(match challenge.kind {
        AuthKind::Phone => LocalCommand::Phone { generation, value },
        AuthKind::Code => LocalCommand::Code { generation, value },
        AuthKind::Password => LocalCommand::Password { generation, value },
        AuthKind::EmailAddress => LocalCommand::EmailAddress { generation, value },
        AuthKind::EmailCode => LocalCommand::EmailCode { generation, value },
        _ => return Err("Stato input non valido".into()),
    })
}

/// Vault commands on the real channel. `None` means "not a vault command".
async fn vault_command(
    live: &mut LiveSession,
    data_root: &Path,
    vault: &mut Option<LiveVault>,
    command: &LocalCommand,
) -> Option<Result<Value>> {
    let result = match command {
        LocalCommand::OpenVault | LocalCommand::AdoptVault { .. } => {
            if let Some(open) = vault.take()
                && let Err(error) = open.close(live).await
            {
                return Some(Err(error.into()));
            }
            let opened = match command {
                LocalCommand::AdoptVault {
                    confirm_chat_id,
                    genesis_hash,
                } => LiveVault::adopt(live, data_root, *confirm_chat_id, genesis_hash)
                    .await
                    .map(|(opened, report)| (opened, json!({"restore": report}))),
                _ => LiveVault::open(live, data_root)
                    .await
                    .map(|opened| (opened, json!({}))),
            };
            match opened {
                Ok((opened, mut report)) => {
                    let status = opened.status(live).await;
                    *vault = Some(opened);
                    status.map(|status| {
                        report["vault"] = status;
                        report
                    })
                }
                Err(error) => Err(error),
            }
        }
        LocalCommand::VaultStatus
        | LocalCommand::DrainUploads
        | LocalCommand::ImportFolder { .. }
        | LocalCommand::ExportVault { .. }
        | LocalCommand::CreateCheckpoint
        | LocalCommand::CheckpointStatus
        | LocalCommand::PruneCheckpoints
        | LocalCommand::VerifyRestore
        | LocalCommand::Reconcile { .. } => {
            let Some(open) = vault.as_ref() else {
                return Some(Err(
                    "Nessun vault aperto: usa open_vault o adopt_vault".into()
                ));
            };
            match command {
                LocalCommand::VaultStatus => open.status(live).await,
                LocalCommand::DrainUploads => open.drain_uploads(live).await,
                LocalCommand::ImportFolder { source } => {
                    open.import_folder(live, source, None).await
                }
                LocalCommand::ExportVault { destination } => open.export(live, destination).await,
                LocalCommand::CreateCheckpoint => open.checkpoint(live).await,
                LocalCommand::CheckpointStatus => open.checkpoint_status().await,
                LocalCommand::PruneCheckpoints => open.prune_checkpoints(live).await,
                LocalCommand::VerifyRestore => open.verify_restore(live).await,
                LocalCommand::Reconcile { copy_checks } => {
                    open.reconcile(live, *copy_checks, "cli", true).await
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(result.map_err(Into::into))
}

async fn drive(
    live: &mut LiveSession,
    data_root: &Path,
    input_dir: Option<&Path>,
    logout: bool,
    probes: Option<&ProbeStore>,
    vault: &mut Option<LiveVault>,
) -> Result<bool> {
    let mut last_error = None::<String>;
    let mut last_result = Value::Null;
    let mut last_challenge = None;
    let mut last_status = None::<Value>;
    loop {
        let challenge = live.advance().await?;
        if last_challenge.is_some_and(|previous| previous != challenge) {
            last_error = None;
            last_result = Value::Null;
        }
        last_challenge = Some(challenge);
        let view = json!({"state":format!("{:?}",challenge.kind),"generation":challenge.generation,"code_delivery":live.session().auth().code_delivery().map(|delivery|format!("{delivery:?}")),"account_verified":live.session().account_id().is_some(),"error":last_error,"result":last_result});
        if let Some(directory) = input_dir {
            if last_status.as_ref() != Some(&view) {
                status(directory, &view)?;
                last_status = Some(view);
            }
        } else {
            println!("Stato Telegram: {:?}", challenge.kind);
        }
        if input_dir.is_none() && challenge.kind == AuthKind::Ready {
            if logout {
                return Ok(true);
            }
            live.load_more_channels().await?;
            for channel in live.channel_page(0, 200)? {
                println!(
                    "{}: {}",
                    channel.chat_id,
                    serde_json::to_string(&channel.title)?
                );
            }
            println!("Accesso verificato. Nessun vault inizializzato e nessun file inviato.");
            return Ok(false);
        }
        if matches!(
            challenge.kind,
            AuthKind::Closed | AuthKind::Closing | AuthKind::LoggingOut
        ) {
            return Ok(false);
        }
        let command = if let Some(directory) = input_dir {
            let next = async {
                let command = read_local_command(directory);
                if !matches!(command, Ok(Some(_))) {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                command
            };
            match live.wait_for_input(next).await? {
                Ok(Some(command)) => command,
                Ok(None) => continue,
                Err(error) => {
                    last_error = Some(error.to_string());
                    continue;
                }
            }
        } else {
            live.wait_for_input(terminal_input(challenge)).await??
        };
        last_error = None;
        last_result = Value::Null;
        if let Some(result) = vault_command(live, data_root, vault, &command).await {
            match result {
                Ok(report) => last_result = json!({"vault": report}),
                Err(error) => last_error = Some(error.to_string()),
            }
            continue;
        }
        let outcome: Result<()> = match command {
            LocalCommand::Probe { action } => match probes {
                Some(store) => match store.execute(live, action).await {
                    Ok(report) => {
                        last_result = json!({"probe":report});
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                },
                None => Err("Modalità probe non abilitata per questa sessione".into()),
            },
            LocalCommand::Close => return Ok(false),
            LocalCommand::Logout => return Ok(true),
            LocalCommand::ListChannels { offset, limit } => match live.load_more_channels().await {
                Ok(()) => {
                    last_result = json!({"channels":live.channel_page(offset,limit)?.into_iter().map(|channel|json!({"chat_id":channel.chat_id,"title":channel.title})).collect::<Vec<_>>(),"complete":live.channels_complete()});
                    Ok(())
                }
                Err(error) => Err(error.into()),
            },
            LocalCommand::SelectChannel { chat_id, vault_id } => {
                match live.select_channel(chat_id, vault_id).await {
                    Ok(selection) => {
                        last_result = json!({"selection":selection,"write_authorized":false,"bootstrap":"unverified"});
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                }
            }
            LocalCommand::InspectBootstrap { before_message_id } => {
                match live.inspect_bootstrap(before_message_id).await {
                    Ok(page) => {
                        last_result = json!({"bootstrap_discovery":page,"write_authorized":false});
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                }
            }
            LocalCommand::CheckBootstrap => match live.check_bootstrap(data_root).await {
                Ok(report) => {
                    last_result = json!({"bootstrap_check":report});
                    Ok(())
                }
                Err(error) => Err(error.into()),
            },
            LocalCommand::PrepareBootstrap => match live.prepare_bootstrap(data_root).await {
                Ok(report) => {
                    last_result = json!({"bootstrap_draft":report});
                    Ok(())
                }
                Err(error) => Err(error.into()),
            },
            LocalCommand::PublishBootstrap {
                confirm_chat_id,
                genesis_hash,
            } => {
                match live
                    .publish_bootstrap(data_root, confirm_chat_id, &genesis_hash)
                    .await
                {
                    Ok(report) => {
                        last_result = json!({"bootstrap_publication":report});
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                }
            }
            command => match input(command, challenge) {
                Ok(input) => live.answer(challenge, input).await.map_err(Into::into),
                Err(error) => Err(error),
            },
        };
        if let Err(error) = outcome {
            if input_dir.is_none() {
                eprintln!("Richiesta non accettata: {error}");
            }
            last_error = Some(error.to_string());
        }
    }
}

pub async fn run(
    dll: PathBuf,
    data_root: PathBuf,
    env_file: PathBuf,
    profile_id: Uuid,
    input_dir: Option<PathBuf>,
    logout: bool,
    probe_dir: Option<PathBuf>,
) -> Result<()> {
    if !dll.is_absolute()
        || !data_root.is_absolute()
        || !env_file.is_absolute()
        || input_dir.as_ref().is_some_and(|path| !path.is_absolute())
        || probe_dir.as_ref().is_some_and(|path| !path.is_absolute())
    {
        return Err("Usa percorsi assoluti per DLL, dati, credenziali e input".into());
    }
    if let Some(directory) = &input_dir {
        std::fs::create_dir_all(directory)?;
    }
    let credentials = credentials::read_file(&env_file)?;
    // Keep redacted diagnostics bounded by a fresh per-invocation temporary file;
    // no payload, account, phone, caption, path, password or code is written.
    let probes = probe_dir
        .as_ref()
        .map(|path| ProbeStore::open(path))
        .transpose()?;
    let sink: Box<dyn ObservationSink> = match &probes {
        Some(store) => Box::new(store.clone()),
        None => Box::new(AuthDiagnosticSink {
            file: tempfile::tempfile()?,
            bytes_written: 0,
        }),
    };
    let mut live = LiveSession::open(dll, &data_root, profile_id, credentials, sink).await?;
    let mut vault = None;
    let result = drive(
        &mut live,
        &data_root,
        input_dir.as_deref(),
        logout,
        probes.as_ref(),
        &mut vault,
    )
    .await;
    // The catalog is closed (WAL checkpoint, lock released) before TDLib.
    if let Some(open) = vault.take() {
        let closed = open.close(&mut live).await;
        if let (Ok(_), Err(error)) = (&result, closed) {
            let _ = live.close().await;
            return Err(error.into());
        }
    }
    match result {
        Ok(true) => live.logout().await?,
        Ok(false) => live.close().await?,
        Err(error) => {
            let _ = live.close().await;
            return Err(error);
        }
    }
    if let Some(directory) = input_dir {
        status(&directory, &json!({"state":"Closed","closed":true}))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_secret_is_consumed_without_being_written_to_status() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("request.json");
        std::fs::write(
            &path,
            br#"{"command":"password","generation":3,"value":"private-password"}"#,
        )
        .unwrap();
        let command = read_local_command(directory.path()).unwrap().unwrap();
        assert!(!path.exists());
        assert!(
            input(
                command,
                Challenge {
                    generation: 4,
                    kind: AuthKind::Password
                }
            )
            .is_err()
        );
        status(
            directory.path(),
            &json!({"state":"Password","generation":4}),
        )
        .unwrap();
        let published: Value =
            serde_json::from_slice(&std::fs::read(directory.path().join("status.json")).unwrap())
                .unwrap();
        assert_eq!(published["protocol"], "gramvault-local-auth-v1");
        assert!(
            !std::fs::read_to_string(directory.path().join("status.json"))
                .unwrap()
                .contains("private-password")
        );
    }
    #[test]
    fn malformed_commands_are_not_executed_or_echoed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("request.json");
        std::fs::write(
            &path,
            br#"{"command":"code","generation":1,"value":"secret","unexpected":true}"#,
        )
        .unwrap();
        let error = read_local_command(directory.path()).err().unwrap();
        assert!(!error.to_string().contains("secret"));
        assert!(path.exists());
    }
    #[test]
    fn vault_commands_parse_and_relative_paths_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("request.json");
        let absolute = directory.path().join("folder");
        for command in [
            json!({"command":"open_vault"}),
            json!({"command":"adopt_vault","confirm_chat_id":-1001,"genesis_hash":"00"}),
            json!({"command":"vault_status"}),
            json!({"command":"import_folder","source":absolute}),
            json!({"command":"export_vault","destination":absolute}),
            json!({"command":"create_checkpoint"}),
            json!({"command":"verify_restore"}),
            json!({"command":"reconcile"}),
        ] {
            std::fs::write(&path, serde_json::to_vec(&command).unwrap()).unwrap();
            assert!(read_local_command(directory.path()).unwrap().is_some());
            assert!(!path.exists());
        }
        std::fs::write(&path, br#"{"command":"reconcile"}"#).unwrap();
        assert!(matches!(
            read_local_command(directory.path()).unwrap(),
            Some(LocalCommand::Reconcile { copy_checks: 20 })
        ));
        for command in [
            json!({"command":"import_folder","source":"relative/folder"}),
            json!({"command":"export_vault","destination":"out"}),
            json!({"command":"reconcile","copy_checks":10_001}),
            json!({"command":"import_folder","source":absolute,"unexpected":true}),
        ] {
            std::fs::write(&path, serde_json::to_vec(&command).unwrap()).unwrap();
            assert!(read_local_command(directory.path()).is_err());
            assert!(path.exists());
        }
    }

    #[test]
    fn invalid_page_or_destination_is_rejected_before_becoming_a_remote_request() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("request.json");
        for command in [
            json!({"command":"list_channels","offset":0,"limit":0}),
            json!({"command":"list_channels","offset":0,"limit":1001}),
            json!({"command":"select_channel","chat_id":42,"vault_id":Uuid::new_v4()}),
            json!({"command":"inspect_bootstrap","before_message_id":-1}),
        ] {
            std::fs::write(&path, serde_json::to_vec(&command).unwrap()).unwrap();
            assert!(read_local_command(directory.path()).is_err());
            assert!(path.exists());
        }
    }
}
