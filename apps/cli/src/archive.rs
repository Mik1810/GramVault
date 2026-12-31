//! Scriptable commands that read only what is on this PC (#128): no Telegram,
//! no writer lock, so they work while the app is open. Each prints one JSON
//! object on standard output and ends with a documented code; the shapes are
//! a contract with scripts, described in `docs/CLI.md`.
mod progress;
pub(crate) mod remote;

use clap::Subcommand;
use gramvault_app::{
    folders::{ExportError, verify_export},
    mirror::{self, Archive},
};
use gramvault_catalog::{CatalogError, CatalogReader, queries::tree::TreeEntry};
use gramvault_domain::{LogicalName, NodeId, NodeKind};
use gramvault_platform::paths::AppPaths;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// Version of the output shapes.
const SCHEMA: u32 = 1;

pub const NAMES: [&str; 6] = [
    "archives",
    "list",
    "verify-export",
    "download",
    "export",
    "upload",
];

#[derive(Subcommand)]
pub enum Command {
    /// List the archives of this PC.
    Archives,
    /// List the folders and files of an archive.
    List {
        /// Name or id, as `archives` prints them.
        #[arg(long)]
        archive: String,
        /// Folder to start from, with `/` between names.
        #[arg(long, default_value = "/")]
        path: String,
        /// Everything below the folder, not only what is in it.
        #[arg(long)]
        recursive: bool,
    },
    /// Check an exported folder against its manifest.
    VerifyExport { folder: PathBuf },
    /// Download one file. Needs the app closed.
    Download {
        #[arg(long)]
        archive: String,
        /// The file, with `/` between names.
        #[arg(long)]
        path: String,
        /// An existing folder of this PC.
        #[arg(long)]
        to: PathBuf,
        /// TDLib's library, when it is not beside this program.
        #[arg(long)]
        tdjson: Option<PathBuf>,
    },
    /// Export a folder, or the whole archive, with its manifest. Needs the app
    /// closed.
    Export {
        #[arg(long)]
        archive: String,
        /// The folder, with `/` between names.
        #[arg(long, default_value = "/")]
        path: String,
        #[arg(long)]
        to: PathBuf,
        #[arg(long)]
        tdjson: Option<PathBuf>,
    },
    /// Upload files and folders, and wait until they are on the channel.
    /// Needs the app closed.
    Upload {
        #[arg(long)]
        archive: String,
        /// An existing folder of the archive, with `/` between names.
        #[arg(long, default_value = "/")]
        to: String,
        #[arg(long)]
        tdjson: Option<PathBuf>,
        /// Files and folders of this PC.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}

/// Exit code 1: the check ran and found files that differ or are missing.
const FOUND_PROBLEMS: u8 = 1;

pub struct Failure {
    pub(crate) exit: u8,
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl Failure {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            exit: 2,
            code: "usage",
            message: message.into(),
        }
    }

    pub(crate) fn not_found(code: &'static str, message: String) -> Self {
        Self {
            exit: 3,
            code,
            message,
        }
    }

    pub(crate) fn unreadable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            exit: 4,
            code,
            message: message.into(),
        }
    }

    /// Prints the error as the one object of the output.
    pub fn report(self) -> ExitCode {
        print(&json!({
            "schema": SCHEMA,
            "ok": false,
            "error": { "code": self.code, "message": self.message },
        }));
        ExitCode::from(self.exit)
    }
}

impl From<CatalogError> for Failure {
    fn from(error: CatalogError) -> Self {
        let code = match error {
            CatalogError::NewerSchema { .. } => "catalog_newer",
            _ => "data_unreadable",
        };
        Self::unreadable(code, error.to_string())
    }
}

/// A closed pipe, as with a script that reads only the start, is not an error.
fn print(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer_pretty(&mut out, value);
    let _ = writeln!(out);
}

pub async fn run(command: Command, data_root: &Path) -> ExitCode {
    let outcome = match command {
        Command::Download {
            archive,
            path,
            to,
            tdjson,
        } => remote::download(data_root, &archive, &path, &to, tdjson).await,
        Command::Export {
            archive,
            path,
            to,
            tdjson,
        } => remote::export(data_root, &archive, &path, &to, tdjson).await,
        Command::Upload {
            archive,
            to,
            tdjson,
            paths,
        } => remote::upload(data_root, &archive, &to, &paths, tdjson).await,
        Command::Archives => archives(data_root),
        Command::List {
            archive,
            path,
            recursive,
        } => list(data_root, &archive, &path, recursive),
        Command::VerifyExport { folder } => verify(&folder),
    };
    match outcome {
        Ok((value, exit)) => {
            print(&value);
            ExitCode::from(exit)
        }
        Err(failure) => failure.report(),
    }
}

/// Each with its account: the archives of the data folder, and the ids of
/// those whose catalog cannot be read.
type Local = (Vec<(i64, Archive)>, Vec<(i64, String)>);

fn local(data_root: &Path) -> Result<Local, Failure> {
    let mut found = Vec::new();
    let mut unreadable = Vec::new();
    for account in folder_names(&data_root.join("accounts"))? {
        let Some(account) = account.parse::<i64>().ok().filter(|id| *id > 0) else {
            continue;
        };
        let archives = mirror::archives(data_root, account)?;
        let vaults = data_root
            .join("accounts")
            .join(account.to_string())
            .join("vaults");
        for name in folder_names(&vaults)? {
            let Ok(id) = uuid::Uuid::parse_str(&name) else {
                continue;
            };
            let catalog = AppPaths::for_vault(data_root, account, id)
                .map(|paths| paths.catalog.join("catalog.sqlite3"));
            if catalog.is_ok_and(|path| path.is_file())
                && !archives.iter().any(|a| a.vault.as_uuid() == id)
            {
                unreadable.push((account, id.to_string()));
            }
        }
        found.extend(archives.into_iter().map(|archive| (account, archive)));
    }
    Ok((found, unreadable))
}

/// None at all when the folder is not there, as before the first sign-in.
fn folder_names(path: &Path) -> Result<Vec<String>, Failure> {
    let failed = |_| Failure::unreadable("data_unreadable", "The data folder cannot be read.");
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        names.extend(entry.map_err(failed)?.file_name().into_string().ok());
    }
    names.sort();
    Ok(names)
}

fn archives(data_root: &Path) -> Result<(Value, u8), Failure> {
    let (found, unreadable) = local(data_root)?;
    let mut items = Vec::new();
    for (_, archive) in found {
        let record = CatalogReader::open(&archive.catalog)?.vault(archive.vault)?;
        items.push(json!({
            "id": archive.vault.as_uuid().to_string(),
            "name": archive.name,
            "encrypted": record.recipient_sha256.is_some(),
            "read_only": record.read_only.is_some(),
            "last_change": record.head_seq,
        }));
    }
    let mut value = json!({ "schema": SCHEMA, "ok": true, "archives": items });
    // Said, so that an archive does not just go missing from a script.
    if !unreadable.is_empty() {
        value["unreadable"] = unreadable.into_iter().map(|(_, id)| id).collect();
    }
    Ok((value, 0))
}

/// The archive called `wanted`, by id first and then by name.
fn pick(data_root: &Path, wanted: &str) -> Result<Archive, Failure> {
    let (found, unreadable) = local(data_root)?;
    if let Ok(id) = uuid::Uuid::parse_str(wanted) {
        if let Some((account, id)) = unreadable
            .iter()
            .find(|(_, other)| *other == id.to_string())
        {
            // Opened again to say why it cannot be read.
            let paths = AppPaths::for_vault(data_root, *account, id.parse().unwrap_or_default())
                .map_err(|_| Failure::unreadable("data_unreadable", "Unusable data folder."))?;
            CatalogReader::open(&paths.catalog.join("catalog.sqlite3"))?;
            return Err(Failure::unreadable(
                "data_unreadable",
                "The catalog cannot be read.",
            ));
        }
        if let Some((_, archive)) = found.iter().find(|(_, a)| a.vault.as_uuid() == id) {
            return Ok(archive.clone());
        }
    }
    let name = wanted.to_lowercase();
    let mut named = found
        .into_iter()
        .filter(|(_, archive)| archive.name.to_lowercase() == name);
    match (named.next(), named.next()) {
        (Some((_, archive)), None) => Ok(archive),
        (None, _) => Err(Failure::not_found(
            "archive_not_found",
            format!("No archive named {wanted} on this PC."),
        )),
        _ => Err(Failure::not_found(
            "archive_ambiguous",
            format!("More than one archive is named {wanted}: use its id."),
        )),
    }
}

/// What is at a path of an archive: its folder or file, and the path as the
/// archive writes it. The folder is the archive's own at `/`.
struct Place<'a> {
    folder: NodeId,
    file: Option<&'a TreeEntry>,
    path: String,
}

type Children<'a> = HashMap<NodeId, Vec<&'a TreeEntry>>;

fn children(tree: &[TreeEntry]) -> Children<'_> {
    let mut children = Children::new();
    for entry in tree {
        if let Some(parent) = entry.node.parent_id {
            children.entry(parent).or_default().push(entry);
        }
    }
    children
}

/// Names are compared as the app does, which ignores case.
fn find<'a>(children: &Children<'a>, root: NodeId, path: &str) -> Result<Place<'a>, Failure> {
    let missing = || {
        Failure::not_found(
            "path_not_found",
            format!("Nothing is at {path} in this archive."),
        )
    };
    let mut folder = root;
    let mut names = Vec::new();
    let mut file = None;
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if file.is_some() {
            return Err(missing());
        }
        let key = LogicalName::new(part).map_err(|_| missing())?;
        let entry = children
            .get(&folder)
            .into_iter()
            .flatten()
            .find(|e| e.node.name.as_ref().is_some_and(|n| n.key() == key.key()))
            .ok_or_else(missing)?;
        names.push(entry.node.name.as_ref().ok_or_else(missing)?.as_str());
        match entry.node.kind {
            NodeKind::Directory => folder = entry.node.id,
            NodeKind::File => file = Some(*entry),
        }
    }
    Ok(Place {
        folder,
        file,
        path: format!("/{}", names.join("/")),
    })
}

fn list(
    data_root: &Path,
    wanted: &str,
    path: &str,
    recursive: bool,
) -> Result<(Value, u8), Failure> {
    let archive = pick(data_root, wanted)?;
    let reader = CatalogReader::open(&archive.catalog)?;
    let record = reader.vault(archive.vault)?;
    let tree = reader.tree(archive.vault)?;
    let children = children(&tree);
    let Place {
        folder,
        file,
        path: start,
    } = find(&children, record.root_id, path)?;

    let mut entries = Vec::new();
    if let Some(entry) = file {
        entries.push((start.clone(), entry));
    } else {
        // Only what hangs from the folder: the content of a trashed folder
        // is not reached.
        let mut open = vec![(folder, start.trim_end_matches('/').to_owned())];
        while let Some((id, at)) = open.pop() {
            for entry in children.get(&id).into_iter().flatten() {
                let Some(name) = &entry.node.name else {
                    continue;
                };
                let here = format!("{at}/{}", name.as_str());
                if recursive && entry.node.kind == NodeKind::Directory {
                    open.push((entry.node.id, here.clone()));
                }
                entries.push((here, *entry));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|(path, entry)| match entry.node.kind {
            NodeKind::Directory => json!({ "path": path, "type": "folder" }),
            NodeKind::File => json!({
                "path": path,
                "type": "file",
                "size": entry.size,
                "sha256": entry.sha256.map(|hash| hex(hash.as_bytes())),
                "uploaded_at": entry.uploaded_at,
            }),
        })
        .collect();
    Ok((
        json!({
            "schema": SCHEMA,
            "ok": true,
            "archive": archive.vault.as_uuid().to_string(),
            "path": start,
            "entries": entries,
        }),
        0,
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn verify(folder: &Path) -> Result<(Value, u8), Failure> {
    let folder = std::path::absolute(folder)
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| {
            Failure::not_found("path_not_found", "That export folder is not there.".into())
        })?;
    let report = verify_export(&folder).map_err(|error| match error {
        ExportError::Manifest => Failure::unreadable(
            "manifest_unreadable",
            "The folder has no readable GramVault export manifest.",
        ),
        error => Failure::unreadable("data_unreadable", error.to_string()),
    })?;
    let ok = report.mismatched.is_empty() && report.incomplete.is_empty();
    Ok((
        json!({
            "schema": SCHEMA,
            "ok": ok,
            "files": report.files,
            "verified": report.verified,
            "mismatched": report.mismatched,
            "incomplete": report.incomplete,
        }),
        if ok { 0 } else { FOUND_PROBLEMS },
    ))
}
