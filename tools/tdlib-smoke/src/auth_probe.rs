use gramvault_app::live_session::LiveSession;
use gramvault_platform::credentials;
use gramvault_telegram::auth::AuthKind;
use gramvault_telegram::requests::Error;
use gramvault_telegram::updates::{Observation, ObservationSink};

struct LocalProbeSink(usize);
impl ObservationSink for LocalProbeSink {
    fn commit(&mut self, observation: &Observation) -> Result<(), Error> {
        // Synthetic profile only. Emit known state names, never payload fields.
        if observation.payload()["@type"] != "updateAuthorizationState" {
            return Ok(());
        }
        let state = match observation.payload()["authorization_state"]["@type"].as_str() {
            Some("authorizationStateWaitTdlibParameters") => "parameters",
            Some("authorizationStateWaitPhoneNumber") => "phone",
            Some("authorizationStateReady") => "ready",
            Some("authorizationStateLoggingOut") => "logging_out",
            Some("authorizationStateClosing") => "closing",
            Some("authorizationStateClosed") => "closed",
            Some(_) => "other_auth_state",
            None => "not_auth_state",
        };
        eprintln!(
            "probe profile_open={} sequence={} kind={:?} state={state}",
            self.0, observation.sequence, observation.kind
        );
        Ok(())
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    if args.len() != 1 {
        return Err("expected one absolute DLL path".into());
    }
    let dll = std::path::PathBuf::from(&args[0]);
    let root = tempfile::tempdir()?;
    let env = root.path().join("synthetic.env");
    // Fixture credentials, never a user's API app or account. No phone is sent.
    std::fs::write(
        &env,
        "TELEGRAM_API_ID=12345\nTELEGRAM_API_HASH=0123456789abcdef0123456789abcdef\n",
    )?;
    let profile = uuid::Uuid::new_v4();
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?
        .block_on(async {
            let mut previous_protected_key = None;
            for index in 0..2 {
                let credentials = credentials::read_file(&env)?;
                let mut session = LiveSession::open(
                    dll.clone(),
                    root.path(),
                    profile,
                    credentials,
                    LocalProbeSink(index + 1),
                )
                .await?;
                let challenge = session.advance().await;
                let close = session.close().await;
                close?;
                if challenge?.kind != AuthKind::Phone {
                    return Err("fresh local profile did not request a phone number".into());
                }
                let protected_key = std::fs::read(
                    root.path()
                        .join("sessions")
                        .join(profile.to_string())
                        .join("database-key.protected"),
                )?;
                if previous_protected_key
                    .as_ref()
                    .is_some_and(|previous| previous != &protected_key)
                {
                    return Err("protected database key changed on restart".into());
                }
                previous_protected_key = Some(protected_key);
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
    println!(
        "{}",
        serde_json::json!({"auth_probe":true,"status":"ok","profile_opens":2,"database_key_reused":true,"prompt":"phone","closed":true,"logged_in":false,"personal_credentials_used":false})
    );
    Ok(())
}
