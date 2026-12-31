//! `download`, `export` and `upload` (#128): they use the app's own sign-in, so
//! the app must be closed. Only `upload` sends anything. Everything that can
//! be refused is refused before the session is opened.
use super::progress;
use super::{Failure, SCHEMA, children, find, pick};
use gramvault_app::{
    cache::ExportOutcome,
    driver::QuietSink,
    live_session::{LiveError, LiveSession},
    mirror::Archive,
    profile::ProfileError,
    proxy::ProxyLine,
    session::Connection,
    vault::{LiveVault, MAX_DROPPED},
};
use gramvault_catalog::{CatalogReader, migrations::SCHEMA_VERSION};
use gramvault_domain::{NodeId, NodeKind};
use gramvault_platform::credentials::{self, Credentials, PROTECTED_FILE};
use gramvault_telegram::auth::AuthKind;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

/// The development file the app also looks for in its data folder.
const API_FILE: &str = "telegram-api.env";
#[cfg(windows)]
const TDJSON: &str = "tdjson.dll";
#[cfg(not(windows))]
const TDJSON: &str = "libtdjson.so";
/// How long Telegram has to be reached before giving up.
const CONNECT: Duration = Duration::from_secs(60);

fn sign_in_needed() -> Failure {
    Failure {
        exit: 5,
        code: "sign_in_needed",
        message: "Open GramVault and sign in, then close it.".into(),
    }
}

fn offline() -> Failure {
    Failure {
        exit: 7,
        code: "offline",
        message: "Telegram cannot be reached.".into(),
    }
}

fn session_failure(error: LiveError) -> Failure {
    match error {
        LiveError::Profile(ProfileError::Lock) => Failure {
            exit: 6,
            code: "app_open",
            message: "Close GramVault first: it is using the Telegram session.".into(),
        },
        LiveError::AuthTimeout => offline(),
        error => Failure::unreadable("session_unavailable", error.to_string()),
    }
}

/// An archive and what was asked of it, checked on this PC alone.
struct Request {
    archive: Archive,
    account: i64,
    node: NodeId,
    /// The folder of the archive itself.
    root: NodeId,
    /// Size of the file asked for; None for a folder.
    file: Option<Option<u64>>,
    read_only: bool,
}

/// The folder of this PC to write in.
fn destination(to: &Path) -> Result<PathBuf, Failure> {
    std::path::absolute(to)
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| {
            Failure::not_found(
                "path_not_found",
                format!("{} is not a folder of this PC.", to.display()),
            )
        })
}

fn request(data_root: &Path, wanted: &str, path: &str) -> Result<Request, Failure> {
    let archive = pick(data_root, wanted)?;
    let reader = CatalogReader::open(&archive.catalog)?;
    // Opening it to write would migrate it, and lock an older app out.
    if reader.schema_version()? != SCHEMA_VERSION {
        return Err(Failure::unreadable(
            "catalog_version",
            "This archive's catalog is of another GramVault version: use the program of the same version.",
        ));
    }
    let record = reader.vault(archive.vault)?;
    let tree = reader.tree(archive.vault)?;
    let children = children(&tree);
    let place = find(&children, record.root_id, path)?;
    Ok(Request {
        account: record.account_id,
        root: record.root_id,
        node: place.file.map_or(place.folder, |entry| entry.node.id),
        file: place
            .file
            .filter(|entry| entry.node.kind == NodeKind::File)
            .map(|entry| entry.size),
        read_only: record.read_only.is_some(),
        archive,
    })
}

/// The app's credentials, from where the app reads them.
fn api(data_root: &Path) -> Result<Credentials, Failure> {
    let named = std::env::var_os("GRAMVAULT_ENV_FILE").map(PathBuf::from);
    let plain = named.or_else(|| Some(data_root.join(API_FILE)).filter(|path| path.is_file()));
    let read = match plain {
        Some(path) => credentials::read_file(&path),
        None => {
            let saved = data_root.join(PROTECTED_FILE);
            if !saved.is_file() {
                return Err(sign_in_needed());
            }
            credentials::read_protected(&saved)
        }
    };
    read.map_err(|error| Failure::unreadable("credentials_unreadable", error.to_string()))
}

/// The app's session: the only one in its data folder. None is created.
fn profile(data_root: &Path) -> Result<Uuid, Failure> {
    let named = std::env::var("GRAMVAULT_PROFILE_ID").ok();
    let found: Vec<Uuid> = match named {
        Some(text) => text.trim().parse().ok().into_iter().collect(),
        None => super::folder_names(&data_root.join("sessions"))?
            .iter()
            .filter_map(|name| name.parse().ok())
            .collect(),
    };
    match found[..] {
        [id] if data_root.join("sessions").join(id.to_string()).is_dir() => Ok(id),
        [_, _, ..] => Err(Failure::unreadable(
            "session_ambiguous",
            "Several saved sessions: choose one with GRAMVAULT_PROFILE_ID.",
        )),
        _ => Err(sign_in_needed()),
    }
}

/// Beside the program, or on Linux where the packages keep it, as the app does:
/// `/usr/lib/gramvault` for `/usr/bin`.
fn packaged(folder: &Path) -> Option<PathBuf> {
    let beside = folder.join(TDJSON);
    if cfg!(windows) || beside.is_file() {
        return Some(beside);
    }
    Some(folder.parent()?.join("lib").join("gramvault").join(TDJSON))
}

fn library(tdjson: Option<PathBuf>) -> Result<PathBuf, Failure> {
    tdjson
        .or_else(|| std::env::var_os("GRAMVAULT_TDJSON").map(PathBuf::from))
        .or_else(|| packaged(std::env::current_exe().ok()?.parent()?))
        .and_then(|path| std::path::absolute(path).ok())
        .filter(|path| path.is_file())
        .ok_or_else(|| Failure::usage(format!("{TDJSON} not found: name it with --tdjson.")))
}

/// Signed in, connected and on the archive of `request`.
async fn connect(
    live: &mut LiveSession,
    data_root: &Path,
    request: &Request,
) -> Result<LiveVault, Failure> {
    // Before anything connects, as the app does.
    ProxyLine::default()
        .open(live, data_root)
        .await
        .map_err(|_| Failure::unreadable("proxy_unreadable", "The saved proxy cannot be used."))?;
    let challenge = live.advance().await.map_err(session_failure)?;
    if challenge.kind != AuthKind::Ready {
        return Err(sign_in_needed());
    }
    if live.session().account_id() != Some(request.account) {
        return Err(Failure::unreadable(
            "other_account",
            "The archive belongs to another Telegram account than the signed-in one.",
        ));
    }
    let deadline = tokio::time::Instant::now() + CONNECT;
    while live.session().connection() != Connection::Ready {
        if tokio::time::Instant::now() >= deadline {
            return Err(offline());
        }
        let pause = tokio::time::sleep(Duration::from_millis(200));
        live.wait_for_input(pause).await.map_err(session_failure)?;
    }
    live.visit_channel(request.archive.chat_id, request.archive.vault.as_uuid())
        .await
        .map_err(session_failure)?;
    LiveVault::open(live, data_root)
        .await
        .map_err(|error| Failure::unreadable("archive_unavailable", error.to_string()))
}

async fn open(
    data_root: &Path,
    tdjson: Option<PathBuf>,
    uploads: bool,
) -> Result<LiveSession, Failure> {
    let dll = library(tdjson)?;
    let profile = profile(data_root)?;
    let api = api(data_root)?;
    let mut live = LiveSession::open(dll, data_root, profile, api, QuietSink)
        .await
        .map_err(session_failure)?;
    live.set_progress_hook(Some(progress::hook(uploads)));
    Ok(live)
}

/// The archive and then the session are closed whatever `done` is.
async fn finish<T>(live: LiveSession, done: T) -> T {
    let _ = live.close().await;
    done
}

/// Serves an archive over WebDAV (#130, a proof of concept) until the standard
/// input ends. Prints where, and at the end how it went.
#[cfg(feature = "developer")]
pub(crate) async fn webdav(
    data_root: &Path,
    archive: &str,
    tdjson: Option<PathBuf>,
) -> Result<(), Failure> {
    use gramvault_app::stream::{loopback, webdav};

    let request = request(data_root, archive, "/")?;
    let mut live = open(data_root, tdjson, false).await?;
    let vault = match connect(&mut live, data_root, &request).await {
        Ok(vault) => vault,
        Err(failure) => return finish(live, Err(failure)).await,
    };
    let password = Uuid::new_v4().simple().to_string();
    let served = async {
        let failed = |error: String| Failure::unreadable("not_served", error);
        let listener = loopback::listen().await.map_err(|e| failed(e.to_string()))?;
        let address = listener.local_addr().map_err(|e| failed(e.to_string()))?;
        println!(
            "{}",
            json!({ "url": format!("http://{address}"), "user": webdav::USER, "password": password })
        );
        let ended = async {
            let rest = || std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            let _ = tokio::task::spawn_blocking(rest).await;
        };
        webdav::serve_vault(&mut live, &vault, listener, &password, ended)
            .await
            .map_err(session_failure)
    }
    .await;
    let _ = vault.close(&mut live).await;
    let served = finish(live, served).await?;
    println!(
        "{}",
        json!({
            "opened": served.opened,
            "refused": served.refused,
            "opening_ms": served.opening.as_millis(),
            "slowest_ms": served.slowest.as_millis(),
        })
    );
    Ok(())
}

pub(super) async fn download(
    data_root: &Path,
    archive: &str,
    path: &str,
    to: &Path,
    tdjson: Option<PathBuf>,
) -> Result<(Value, u8), Failure> {
    let request = request(data_root, archive, path)?;
    let Some(size) = request.file else {
        return Err(Failure::not_found(
            "not_a_file",
            format!("{path} is a folder: use export."),
        ));
    };
    let destination = destination(to)?;
    let mut live = open(data_root, tdjson, false).await?;
    let vault = match connect(&mut live, data_root, &request).await {
        Ok(vault) => vault,
        Err(failure) => return finish(live, Err(failure)).await,
    };
    let outcome = vault
        .download_file(&mut live, request.node, &destination)
        .await;
    let _ = vault.close(&mut live).await;
    let outcome = finish(live, outcome).await.map_err(|error| Failure {
        exit: 1,
        code: "download_failed",
        message: error.to_string(),
    })?;
    // Renaming on a taken name, a download always writes.
    let (ExportOutcome::Written(file) | ExportOutcome::Skipped(file)) = outcome;
    Ok((
        json!({
            "schema": SCHEMA,
            "ok": true,
            "file": file.to_string_lossy(),
            "size": size,
        }),
        0,
    ))
}

pub(super) async fn export(
    data_root: &Path,
    archive: &str,
    path: &str,
    to: &Path,
    tdjson: Option<PathBuf>,
) -> Result<(Value, u8), Failure> {
    let request = request(data_root, archive, path)?;
    if request.file.is_some() {
        return Err(Failure::not_found(
            "not_a_folder",
            format!("{path} is a file: use download."),
        ));
    }
    let destination = destination(to)?;
    let node = Some(request.node).filter(|node| *node != request.root);
    let mut live = open(data_root, tdjson, false).await?;
    let vault = match connect(&mut live, data_root, &request).await {
        Ok(vault) => vault,
        Err(failure) => return finish(live, Err(failure)).await,
    };
    let report = vault.export_subtree(&mut live, node, &destination).await;
    let _ = vault.close(&mut live).await;
    let report = finish(live, report).await.map_err(|error| Failure {
        exit: 1,
        code: "export_failed",
        message: error.to_string(),
    })?;
    let verify = report.verify.unwrap_or_default();
    Ok((
        json!({
            "schema": SCHEMA,
            "ok": report.complete,
            "folder": report.root.to_string_lossy(),
            "files": verify.files,
            "verified": verify.verified,
            "mismatched": verify.mismatched,
            "incomplete": verify.incomplete,
        }),
        if report.complete { 0 } else { 1 },
    ))
}

pub(super) async fn upload(
    data_root: &Path,
    archive: &str,
    to: &str,
    paths: &[PathBuf],
    tdjson: Option<PathBuf>,
) -> Result<(Value, u8), Failure> {
    let request = request(data_root, archive, to)?;
    if request.file.is_some() {
        return Err(Failure::not_found(
            "not_a_folder",
            format!("{to} is a file of the archive."),
        ));
    }
    if request.read_only {
        return Err(Failure::unreadable(
            "archive_read_only",
            "This archive is read-only on this PC: open it in GramVault to see why.",
        ));
    }
    // The app takes as many at once: never a part of them in silence.
    if paths.len() > MAX_DROPPED {
        return Err(Failure::usage(format!(
            "At most {MAX_DROPPED} files and folders at once."
        )));
    }
    let mut sources = Vec::new();
    for path in paths {
        let source = std::path::absolute(path)
            .ok()
            .filter(|path| path.symlink_metadata().is_ok())
            .ok_or_else(|| {
                Failure::not_found(
                    "path_not_found",
                    format!("{} is not on this PC.", path.display()),
                )
            })?;
        sources.push(source);
    }
    let parent = Some(request.node).filter(|node| *node != request.root);
    let mut live = open(data_root, tdjson, true).await?;
    let vault = match connect(&mut live, data_root, &request).await {
        Ok(vault) => vault,
        Err(failure) => return finish(live, Err(failure)).await,
    };
    let uploaded = vault.upload_paths(&mut live, sources, parent).await;
    let _ = vault.close(&mut live).await;
    let uploaded = finish(live, uploaded).await.map_err(|error| Failure {
        exit: 1,
        code: "upload_failed",
        message: error.to_string(),
    })?;
    let ok = uploaded.complete();
    let mut value = json!({
        "schema": SCHEMA,
        "ok": ok,
        "files": uploaded.files,
        "folders": uploaded.folders,
        "skipped": uploaded.skipped,
        "failed": uploaded.failed,
        "also_sent": uploaded.also_sent,
        "still_queued": uploaded.still_queued,
    });
    if let Some(reason) = uploaded.stopped {
        value["stopped"] = reason.into();
    }
    Ok((value, if ok { 0 } else { 1 }))
}
