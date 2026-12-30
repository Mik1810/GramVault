use clap::{Parser, Subcommand};
use gramvault_app::config::{AppConfig, ConfigError};
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
mod archive;
#[cfg(feature = "developer")]
mod auth;
#[cfg(feature = "developer")]
mod developer;
#[cfg(feature = "developer")]
mod probe;

#[derive(Parser)]
#[command(
    name = "gramvault-cli",
    version,
    about = "Your GramVault archives from the command line, for scripts"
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
    #[cfg(feature = "developer")]
    #[command(flatten)]
    Developer(developer::Command),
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

async fn run_archive(
    command: archive::Command,
    config: Result<AppConfig, ConfigError>,
) -> ExitCode {
    let root = config
        .map_err(|error| error.to_string())
        .and_then(|config| match config.data_directory {
            Some(path) => Ok(path),
            None => {
                gramvault_platform::paths::default_data_root().map_err(|error| error.to_string())
            }
        });
    match (command, root) {
        (command, Ok(root)) => archive::run(command, &root).await,
        (_, Err(error)) => archive::Failure::usage(error).report(),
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
    let config = load_config(&arguments);
    match arguments.command {
        Command::Archive(command) => run_archive(command, config).await,
        #[cfg(feature = "developer")]
        Command::Developer(command) => {
            let done = match config {
                Ok(config) => developer::run(command, config).await,
                Err(error) => Err(error.into()),
            };
            match done {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("GramVault: {error}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
