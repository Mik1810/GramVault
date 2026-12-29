use clap::{Parser, Subcommand};
use gramvault_app::config::{AppConfig, ConfigError};
use gramvault_app::{logging, runtime::AppRuntime};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use uuid::Uuid;
mod archive;
mod auth;
mod probe;

#[derive(Parser)]
#[command(
    name = "gramvault-cli",
    about = "Diagnostica locale e gestione dell'archivio GramVault"
)]
struct Arguments {
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Archive(archive::Command),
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

fn load_config(arguments: &Arguments) -> Result<AppConfig, ConfigError> {
    let mut config = match &arguments.config {
        Some(path) => {
            if !path.is_absolute() {
                return Err(ConfigError::RelativeDirectory);
            }
            let file = std::fs::File::open(path).map_err(|_| ConfigError::Invalid)?;
            let mut bytes = Vec::new();
            file.take(64 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| ConfigError::Invalid)?;
            AppConfig::from_json(&bytes)?
        }
        None => AppConfig::default(),
    };
    if let Some(path) = &arguments.data_dir {
        config.data_directory = Some(path.clone());
    }
    config.validate()?;
    Ok(config)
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

async fn run(arguments: Arguments) -> Result<(), Box<dyn std::error::Error>> {
    let config = load_config(&arguments)?;
    logging::install(config.log_level)?;
    match arguments.command {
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
        // Handled before: they report in JSON and have their own codes.
        Command::Archive(_) => unreachable!("run by main"),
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

/// Whether the command line names one of the archive commands, after the
/// options that come before it.
fn asks_for_archive() -> bool {
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        if word == "--data-dir" || word == "--config" {
            words.next();
        } else if !word.starts_with('-') {
            return archive::NAMES.contains(&word.as_str());
        }
    }
    false
}

async fn run_archive(arguments: Arguments) -> ExitCode {
    let root = load_config(&arguments)
        .map_err(|error| error.to_string())
        .and_then(|config| match config.data_directory {
            Some(path) => Ok(path),
            None => {
                gramvault_platform::paths::default_data_root().map_err(|error| error.to_string())
            }
        });
    match (arguments.command, root) {
        (Command::Archive(command), Ok(root)) => archive::run(command, &root).await,
        (_, Err(error)) => archive::Failure::usage(error).report(),
        _ => unreachable!("only called for an archive command"),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments = match Arguments::try_parse() {
        Ok(arguments) => arguments,
        // A script gets JSON also for a command line it got wrong.
        Err(error) if error.use_stderr() && asks_for_archive() => {
            return archive::Failure::usage(error.render().to_string()).report();
        }
        Err(error) => error.exit(),
    };
    if matches!(arguments.command, Command::Archive(_)) {
        return run_archive(arguments).await;
    }
    match run(arguments).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("GramVault: {error}");
            ExitCode::FAILURE
        }
    }
}
