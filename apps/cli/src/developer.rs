//! Tools for who develops GramVault: signing in from a terminal, probes that
//! send real messages, checks of a catalog by its ids. They may change at any
//! time and are left out of every package: only the `developer` feature, on by
//! default in a build from source, brings them in.
use crate::{auth, probe};
use clap::Subcommand;
use gramvault_app::{config::AppConfig, logging, runtime::AppRuntime};
use std::io::Write;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Command {
    #[command(flatten)]
    Probe(probe::Command),
    /// Authenticate interactively or through a local headless input directory.
    Auth {
        #[arg(long)]
        dll: PathBuf,
        #[arg(long)]
        env_file: PathBuf,
        #[arg(long)]
        profile_id: Uuid,
        #[arg(long)]
        input_dir: Option<PathBuf>,
        #[arg(long)]
        logout: bool,
        /// Enable diagnostic probe commands in the private input broker.
        #[arg(long)]
        probe_dir: Option<PathBuf>,
    },
    /// Validate local settings without network access or credential disclosure.
    Doctor {
        #[arg(long)]
        env_file: Option<PathBuf>,
    },
    /// Check a vault's catalog, read-only and offline. Prints JSON; exits with
    /// an error when the check finds one.
    Fsck {
        #[arg(long)]
        account_id: i64,
        #[arg(long)]
        vault_id: Uuid,
    },
    /// Show the space a vault's files take, read-only and offline. Prints JSON.
    Stats {
        #[arg(long)]
        account_id: i64,
        #[arg(long)]
        vault_id: Uuid,
        /// How many of the largest files to list.
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u16).range(1..=1000))]
        top: u16,
    },
    /// Serve an archive over WebDAV on 127.0.0.1, read-only, until the
    /// standard input ends (#130). Needs the app closed.
    Webdav {
        /// Name or id, as `archives` prints them.
        #[arg(long)]
        archive: String,
        #[arg(long)]
        tdjson: Option<PathBuf>,
    },
    /// Acquire and hold the real OS writer lock for diagnostic use.
    LockProbe {
        #[arg(long)]
        account_id: i64,
        #[arg(long)]
        vault_id: Uuid,
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u64).range(0..=60_000))]
        hold_ms: u64,
    },
}

/// The vault's catalog opened read-only: no migration, no writer lock, so it
/// works while the app has the archive open.
fn open_reader(
    config: &AppConfig,
    account_id: i64,
    vault_id: Uuid,
) -> Result<(gramvault_catalog::CatalogReader, gramvault_domain::VaultId), Box<dyn std::error::Error>>
{
    let root = config
        .data_directory
        .clone()
        .map(Ok)
        .unwrap_or_else(gramvault_platform::paths::default_data_root)?;
    let paths = gramvault_platform::paths::AppPaths::for_vault(&root, account_id, vault_id)?;
    let reader = gramvault_catalog::CatalogReader::open(&paths.catalog.join("catalog.sqlite3"))?;
    let vault = gramvault_domain::VaultId::from_bytes(*vault_id.as_bytes())?;
    Ok((reader, vault))
}

pub async fn run(command: Command, config: AppConfig) -> Result<(), Box<dyn std::error::Error>> {
    logging::install(config.log_level)?;
    match command {
        Command::Auth {
            dll,
            env_file,
            profile_id,
            input_dir,
            logout,
            probe_dir,
        } => {
            let root = config
                .data_directory
                .clone()
                .map(Ok)
                .unwrap_or_else(gramvault_platform::paths::default_data_root)?;
            auth::run(
                dll, root, env_file, profile_id, input_dir, logout, probe_dir,
            )
            .await?;
        }
        Command::Probe(command) => {
            let root = config
                .data_directory
                .clone()
                .map(Ok)
                .unwrap_or_else(gramvault_platform::paths::default_data_root)?;
            command.run(root).await?;
        }
        Command::Doctor { env_file } => {
            if let Some(path) = &env_file
                && let Err(error) = gramvault_platform::credentials::validate_file(path)
            {
                logging::record("credentials_invalid", None, None, false);
                return Err(error.to_string().into());
            }
            let root = config
                .data_directory
                .clone()
                .map(Ok)
                .unwrap_or_else(gramvault_platform::paths::default_data_root)?;
            println!(
                "{}",
                serde_json::json!({"configuration_valid":true,"absolute_data_directory":root.is_absolute(),"credentials_validated":env_file.is_some(),"logged_in":false})
            );
        }
        Command::Fsck {
            account_id,
            vault_id,
        } => {
            let (reader, vault) = open_reader(&config, account_id, vault_id)?;
            let value = gramvault_app::fsck::check_json(&reader.check(vault)?);
            println!("{}", serde_json::to_string_pretty(&value)?);
            if value["errors"] != 0 {
                return Err(format!("the check found {} kinds of error", value["errors"]).into());
            }
        }
        Command::Stats {
            account_id,
            vault_id,
            top,
        } => {
            let (reader, vault) = open_reader(&config, account_id, vault_id)?;
            let value = gramvault_app::fsck::space_json(&reader.space(vault, top)?);
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Command::Webdav { archive, tdjson } => {
            let root = config
                .data_directory
                .clone()
                .map(Ok)
                .unwrap_or_else(gramvault_platform::paths::default_data_root)?;
            crate::archive::remote::webdav(&root, &archive, tdjson)
                .await
                .map_err(|failure| format!("{}: {}", failure.code, failure.message))?;
        }
        Command::LockProbe {
            account_id,
            vault_id,
            hold_ms,
        } => {
            let _runtime = AppRuntime::open(config, account_id, vault_id)?;
            println!("{}", serde_json::json!({"writer_lock_held":true}));
            std::io::stdout().flush()?;
            tokio::time::sleep(std::time::Duration::from_millis(hold_ms)).await;
            logging::record("shutdown", None, None, true);
        }
    }
    Ok(())
}
