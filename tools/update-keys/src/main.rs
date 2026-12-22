//! The keys of GramVault's updates (#82): creates the key file, shows its
//! public keys and signs packages, each with SLH-DSA and Ed25519
//! (crates/update-signature).
//!
//! The password comes from GRAMVAULT_UPDATE_KEYS_PASSWORD when it is set (the
//! release workflow), otherwise it is asked for on the terminal.

use clap::{Parser, Subcommand};
use gramvault_update_signature::{
    LINUX_APPIMAGE, ManifestEntry, PublicKeys, Signatures, SigningKeys, WINDOWS_MSI, generate,
    manifest, public_keys,
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const PASSWORD_VARIABLE: &str = "GRAMVAULT_UPDATE_KEYS_PASSWORD";
const MIN_PASSWORD: usize = 12;

#[derive(Parser)]
#[command(
    name = "gramvault-update-keys",
    about = "The signing keys of GramVault's updates"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Creates a new key file. Keep it, and its password, out of the repository.
    Generate {
        /// Where to write the key file; it must not exist.
        #[arg(long)]
        out: PathBuf,
    },
    /// Checks a key file and its password without signing anything: both
    /// secret keys open and match packaging/update/public-keys.json.
    Check {
        #[arg(long)]
        keys: PathBuf,
    },
    /// Prints the public keys of a key file, as JSON.
    Public {
        #[arg(long)]
        keys: PathBuf,
    },
    /// Signs packages for a version: writes <package>.sig (SLH-DSA, the one
    /// Tauri's updater reads) and <package>.ed25519.sig beside each.
    Sign {
        #[arg(long)]
        keys: PathBuf,
        #[arg(long)]
        version: String,
        #[arg(required = true)]
        packages: Vec<PathBuf>,
        /// Sign with keys other than GramVault's (tests only).
        #[arg(long)]
        other_keys: bool,
    },
    /// Writes latest.json from signed packages: each package's address is
    /// <base-url>/<file name>, its signatures the files `sign` wrote.
    Manifest {
        #[arg(long)]
        version: String,
        #[arg(long)]
        base_url: String,
        #[arg(long)]
        msi: Option<PathBuf>,
        #[arg(long)]
        appimage: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Generate { out } => {
            if out.exists() {
                return Err(format!("{} already exists", out.display()));
            }
            let password = new_password()?;
            eprintln!("Creating the keys (a few seconds)...");
            let (key_file, keys) = generate(&password).map_err(|error| error.to_string())?;
            write_new(&out, &key_file)?;
            eprintln!(
                "Key file written to {}. Keep it and its password safe, with a backup.",
                out.display()
            );
            println!("{}", keys.to_json());
            Ok(())
        }
        Command::Check { keys } => {
            let password = password("Password of the key file: ")?;
            let signing =
                SigningKeys::open(&read(&keys)?, &password).map_err(|error| error.to_string())?;
            if *signing.public_keys() != PublicKeys::release() {
                return Err(
                    "the key file opens, but its keys are not those of packaging/update/public-keys.json"
                        .to_string(),
                );
            }
            println!("key file and password are good: GramVault's release keys");
            Ok(())
        }
        Command::Public { keys } => {
            let key_file = read(&keys)?;
            println!(
                "{}",
                public_keys(&key_file)
                    .map_err(|error| error.to_string())?
                    .to_json()
            );
            Ok(())
        }
        Command::Manifest {
            version,
            base_url,
            msi,
            appimage,
            out,
        } => {
            let packages: Vec<(&str, PathBuf)> = [(WINDOWS_MSI, msi), (LINUX_APPIMAGE, appimage)]
                .into_iter()
                .filter_map(|(target, path)| path.map(|path| (target, path)))
                .collect();
            if packages.is_empty() {
                return Err("give --msi, --appimage or both".to_string());
            }
            let mut read_entries = Vec::new();
            for (target, path) in &packages {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| format!("{}: not a file name", path.display()))?;
                let url = format!("{}/{name}", base_url.trim_end_matches('/'));
                let signatures = Signatures {
                    slh_dsa: read_beside(path, ".sig")?,
                    ed25519: read_beside(path, ".ed25519.sig")?,
                };
                read_entries.push((*target, url, signatures));
            }
            let entries: Vec<ManifestEntry> = read_entries
                .iter()
                .map(|(target, url, signatures)| ManifestEntry {
                    target,
                    url,
                    signatures,
                })
                .collect();
            std::fs::write(&out, manifest(&version, &entries) + "\n")
                .map_err(|error| format!("{}: {error}", out.display()))?;
            println!("{} written for {version}", out.display());
            Ok(())
        }
        Command::Sign {
            keys,
            version,
            packages,
            other_keys,
        } => {
            let password = password("Password of the key file: ")?;
            let signing =
                SigningKeys::open(&read(&keys)?, &password).map_err(|error| error.to_string())?;
            // Packages that GramVault itself would refuse: a key file other
            // than the one of packaging/update/public-keys.json.
            if !other_keys && *signing.public_keys() != PublicKeys::release() {
                return Err(
                    "these are not the keys of packaging/update/public-keys.json \
                     (--other-keys signs anyway, for tests)"
                        .to_string(),
                );
            }
            for package in packages {
                let bytes = std::fs::read(&package)
                    .map_err(|error| format!("{}: {error}", package.display()))?;
                let name = package
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| format!("{}: not a file name", package.display()))?;
                let signatures = signing
                    .sign(&bytes, name, &version)
                    .map_err(|error| format!("{name}: {error}"))?;
                write_beside(&package, ".sig", &signatures.slh_dsa)?;
                write_beside(&package, ".ed25519.sig", &signatures.ed25519)?;
                println!("{name}: signed for {version}");
            }
            Ok(())
        }
    }
}

fn password(prompt: &str) -> Result<String, String> {
    if let Ok(password) = std::env::var(PASSWORD_VARIABLE) {
        return Ok(password);
    }
    rpassword::prompt_password(prompt).map_err(|error| error.to_string())
}

fn new_password() -> Result<String, String> {
    let first = password("New password for the key file: ")?;
    if first.chars().count() < MIN_PASSWORD {
        return Err(format!(
            "the password needs at least {MIN_PASSWORD} characters"
        ));
    }
    if std::env::var(PASSWORD_VARIABLE).is_err() {
        let again = rpassword::prompt_password("The same password again: ")
            .map_err(|error| error.to_string())?;
        if again != first {
            return Err("the two passwords differ".to_string());
        }
    }
    Ok(first)
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn write_new(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    file.write_all(text.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn read_beside(package: &Path, suffix: &str) -> Result<String, String> {
    let mut path = package.as_os_str().to_owned();
    path.push(suffix);
    Ok(read(Path::new(&path))?.trim().to_string())
}

fn write_beside(package: &Path, suffix: &str, text: &str) -> Result<(), String> {
    let mut path = package.as_os_str().to_owned();
    path.push(suffix);
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", Path::new(&path).display()))
}
