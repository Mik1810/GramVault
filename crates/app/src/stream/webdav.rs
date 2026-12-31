//! Proof of concept for #130, compiled for the tests and the developer build
//! of the CLI only: an archive as a read-only WebDAV server on 127.0.0.1, for
//! rclone and file managers.
//!
//! The listing comes from the catalog, the bytes from the reader of the
//! player. What is missing before it can be a feature is in
//! docs/validation/WEBDAV.md.

use super::loopback::{self, Asked, MAX_CONNECTIONS, MAX_REQUEST, REQUEST_LIMIT};
use super::{OpenStream, Player, Source, StreamFile};
use crate::live_session::{LiveError, LiveSession};
use crate::vault::LiveVault;
use gramvault_catalog::{
    CatalogError, CatalogHandle,
    queries::{NodeEntry, PageSize, children::ChildrenQuery},
};
use gramvault_domain::{NodeId, NodeKind, VaultId};
use gramvault_telegram::client::Requests;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

/// Times a listing is begun again when the catalog changes under it.
const LISTINGS: usize = 5;

/// Files kept open at the same time.
const MAX_OPEN: usize = 16;
/// A file nobody has read for this long is closed, and its copy deleted.
const UNUSED: Duration = Duration::from_secs(30);

pub const USER: &str = "gramvault";

/// Where the bytes of a file come from.
pub(super) trait Files<S>: Send + Sync {
    /// None when it cannot be read now.
    fn open(&self, node: NodeId) -> impl Future<Output = Option<Arc<StreamFile<S>>>> + Send;
}

/// The archive offered and who may read it.
pub(super) struct Dav<F> {
    pub catalog: CatalogHandle,
    pub vault: VaultId,
    pub root: NodeId,
    pub files: F,
    /// The only `Authorization` accepted.
    pub authorization: String,
}

type Reader = Arc<StreamFile<Requests>>;
type Ask = (NodeId, oneshot::Sender<Option<Reader>>);

/// Asks whoever owns the session to open a file: only they can.
struct Session(mpsc::Sender<Ask>);

impl Files<Requests> for Session {
    async fn open(&self, node: NodeId) -> Option<Reader> {
        let (reply, answer) = oneshot::channel();
        self.0.send((node, reply)).await.ok()?;
        answer.await.ok()?
    }
}

/// How it went, for the measures.
#[derive(Debug, Default)]
pub struct Served {
    pub opened: usize,
    pub refused: Vec<String>,
    pub opening: Duration,
    pub slowest: Duration,
}

struct Open {
    node: NodeId,
    stream: OpenStream,
    asked: Instant,
}

impl Open {
    /// No answer holds it: only the stream and what goes on beside it do.
    fn unused(&self) -> bool {
        Arc::strong_count(&self.stream.reader) <= 2
    }
}

/// Serves `vault` on `listener` until `until` is over, to who knows
/// `password`. It only reads: nothing is sent to the channel.
pub async fn serve_vault(
    live: &mut LiveSession,
    vault: &LiveVault,
    listener: TcpListener,
    password: &str,
    until: impl Future<Output = ()>,
) -> Result<Served, LiveError> {
    let (asks, mut asked) = mpsc::channel(MAX_CONNECTIONS);
    let (catalog, id, root) = vault.offered();
    let server = serve(
        listener,
        Dav {
            catalog,
            vault: id,
            root,
            files: Session(asks),
            authorization: authorization(password),
        },
    );
    let mut served = Served::default();
    let mut open: Vec<Open> = Vec::new();
    tokio::pin!(until);
    let ended = loop {
        let next = async {
            tokio::select! {
                () = &mut until => None,
                ask = asked.recv() => ask,
            }
        };
        let (node, reply) = match live.wait_for_input(next).await {
            Ok(Some(ask)) => ask,
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        };
        // Those forgotten go, and the oldest when there is no room.
        open.sort_by_key(|one| one.asked);
        let mut index = 0;
        while index < open.len() {
            let one = &open[index];
            let old = one.asked.elapsed() >= UNUSED && one.node != node;
            let ended = one.stream.reader.ended().is_some();
            let room = open.len() < MAX_OPEN || one.node == node;
            if one.unused() && (old || ended || !room) {
                open.remove(index).stream.close(live).await;
            } else {
                index += 1;
            }
        }
        if let Some(one) = open.iter_mut().find(|one| one.node == node) {
            one.asked = Instant::now();
            let _ = reply.send(Some(one.stream.reader()));
            continue;
        }
        let begun = Instant::now();
        let stream = if open.len() < MAX_OPEN {
            vault
                .open_stream(live, node)
                .await
                .map_err(|error| error.to_string())
        } else {
            Err("too many files open".to_owned())
        };
        match stream {
            Ok((stream, _)) => {
                served.opened += 1;
                served.opening += begun.elapsed();
                served.slowest = served.slowest.max(begun.elapsed());
                let _ = reply.send(Some(stream.reader()));
                open.push(Open {
                    node,
                    stream,
                    asked: Instant::now(),
                });
            }
            Err(error) => {
                served.refused.push(error);
                let _ = reply.send(None);
            }
        }
    };
    server.abort();
    let _ = server.await;
    for one in open {
        one.stream.close(live).await;
    }
    ended.map(|()| served)
}

/// Serves until the task returned is aborted: the answers go with it.
pub(super) fn serve<S: Source + 'static, F: Files<S> + 'static>(
    listener: TcpListener,
    dav: Dav<F>,
) -> JoinHandle<()> {
    let dav = Arc::new(dav);
    tokio::spawn(async move {
        let Ok(host) = listener.local_addr().map(|address| address.to_string()) else {
            return;
        };
        let mut answers = JoinSet::new();
        loop {
            tokio::select! {
                Some(_) = answers.join_next() => {}
                connection = listener.accept(), if answers.len() < MAX_CONNECTIONS => match connection {
                    Ok((mut connection, _)) => {
                        let (dav, host) = (dav.clone(), host.clone());
                        answers.spawn(async move {
                            let (from, to) = connection.split();
                            // A client that hangs up has what it wanted.
                            let _ = answer(&dav, &host, from, to).await;
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
                },
            }
        }
    })
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Request {
    /// A header given twice is refused: no client does it with these.
    fn header(&self, name: &str) -> Result<Option<&str>, u16> {
        let mut all = self
            .headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let first = all.next().map(|(_, value)| value.as_str());
        if all.next().is_some() {
            Err(400)
        } else {
            Ok(first)
        }
    }
}

/// The request and its body, which is only read to its end: every `PROPFIND`
/// is answered with all the properties there are.
async fn read_request(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Result<Request, u16>> {
    let mut from = BufReader::new(from).take(MAX_REQUEST as u64);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        from.read_line(&mut line).await?;
        if !line.ends_with("\r\n") {
            return Ok(Err(400));
        }
        line.truncate(line.len() - 2);
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    let mut lines = lines.into_iter();
    let first = lines.next().unwrap_or_default();
    let words: Vec<&str> = first.split(' ').collect();
    let [method, path, "HTTP/1.1" | "HTTP/1.0"] = words[..] else {
        return Ok(Err(400));
    };
    let mut headers = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Ok(Err(400));
        };
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    let request = Request {
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
    };
    if !matches!(request.header("Transfer-Encoding"), Ok(None)) {
        return Ok(Err(411));
    }
    // A file being uploaded is not waited for: it is refused anyway.
    if request.method == "PROPFIND" {
        let length = match request.header("Content-Length") {
            Ok(length) => length.unwrap_or("0").parse::<u64>().map_err(|_| 400),
            Err(status) => Err(status),
        };
        match length {
            Ok(length) if length <= from.limit() => {
                let mut body = vec![0; usize::try_from(length).unwrap_or(0)];
                from.read_exact(&mut body).await?;
            }
            Ok(_) => return Ok(Err(413)),
            Err(status) => return Ok(Err(status)),
        }
    }
    Ok(Ok(request))
}

async fn answer<S: Source, F: Files<S>>(
    dav: &Dav<F>,
    host: &str,
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let request = tokio::time::timeout(REQUEST_LIMIT, read_request(&mut from))
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
    let request = match request.and_then(|request| dav.admit(host, &request).map(|()| request)) {
        Ok(request) => request,
        Err(status) => return refuse(&mut to, status).await,
    };
    let work = dav.reply(&request, &mut to);
    let gone = async {
        let mut rest = [0; 64];
        while from.read(&mut rest).await.is_ok_and(|count| count > 0) {}
    };
    tokio::select! {
        done = work => done,
        () = gone => Ok(()),
    }
}

/// A file or folder: the archive itself has no entry in the catalog's lists.
enum Found {
    Root,
    Entry(Box<NodeEntry>),
}

impl<F> Dav<F> {
    /// Nothing of the archive, not even whether a name exists, is said to
    /// whoever does not know the password.
    fn admit(&self, host: &str, request: &Request) -> Result<(), u16> {
        // A web page that got here under another name.
        if request.header("Host")? != Some(host) {
            return Err(403);
        }
        let given = request.header("Authorization")?.unwrap_or_default();
        // As digests, so that the time taken says nothing.
        if Sha256::digest(given) != Sha256::digest(&self.authorization) {
            return Err(401);
        }
        match request.method.as_str() {
            "OPTIONS" | "PROPFIND" | "GET" | "HEAD" => Ok(()),
            // Not 405: to a MKCOL it means that the folder is already there,
            // and rclone would report it as made.
            "PUT" | "DELETE" | "MKCOL" | "MOVE" | "COPY" | "PROPPATCH" | "LOCK" | "UNLOCK" => {
                Err(403)
            }
            _ => Err(405),
        }
    }

    async fn reply<S: Source>(
        &self,
        request: &Request,
        to: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<()>
    where
        F: Files<S>,
    {
        if request.method == "OPTIONS" {
            return respond(to, 200, "DAV: 1\r\n", "").await;
        }
        let Some(names) = names(&request.path) else {
            return refuse(to, 400).await;
        };
        let found = match self.find(&names).await {
            Ok(Some(found)) => found,
            Ok(None) => return refuse(to, 404).await,
            Err(_) => return refuse(to, 503).await,
        };
        if request.method == "PROPFIND" {
            return match self.properties(request, &names, &found).await {
                Ok(body) => {
                    let media = "Content-Type: application/xml; charset=utf-8\r\n";
                    respond(to, 207, media, &body).await
                }
                Err(status) => refuse(to, status).await,
            };
        }
        let Found::Entry(entry) = found else {
            return refuse(to, 405).await;
        };
        if entry.node.kind == NodeKind::Directory {
            return refuse(to, 405).await;
        }
        let size = entry.size.unwrap_or(0);
        if request.method == "HEAD" || size == 0 {
            let head = format!(
                "HTTP/1.1 200 OK\r\n{COMMON}Content-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Length: {size}\r\n\r\n"
            );
            to.write_all(head.as_bytes()).await?;
            return to.shutdown().await;
        }
        let Some(reader) = self.files.open(entry.node.id).await else {
            return refuse(to, 503).await;
        };
        let range = match request.header("Range") {
            Ok(range) => range.map(str::to_owned),
            Err(status) => return refuse(to, status).await,
        };
        // The way of the player, with an address for this answer alone.
        let player = Player::default();
        let path = player.offer(reader, "");
        loopback::send(&player, &Asked { path, range }, to).await
    }

    async fn find(&self, names: &[String]) -> Result<Option<Found>, CatalogError> {
        let mut found = Found::Root;
        for name in names {
            let parent = match &found {
                Found::Root => self.root,
                Found::Entry(entry) if entry.node.kind == NodeKind::Directory => entry.node.id,
                Found::Entry(_) => return Ok(None),
            };
            // The catalog has no search by exact name for readers yet.
            let entry = self.children(parent).await?.into_iter().find(|entry| {
                entry
                    .node
                    .name
                    .as_ref()
                    .is_some_and(|own| own.as_str() == name)
            });
            match entry {
                Some(entry) => found = Found::Entry(Box::new(entry)),
                None => return Ok(None),
            }
        }
        Ok(Some(found))
    }

    /// Everything in a folder, from one state of the catalog.
    async fn children(&self, parent: NodeId) -> Result<Vec<NodeEntry>, CatalogError> {
        let mut tries = 1;
        'again: loop {
            let mut query = ChildrenQuery::new(self.vault, parent);
            query.limit = PageSize::new(1000)?;
            let (mut all, mut cursor) = (Vec::new(), None);
            loop {
                match self.catalog.children(query.clone(), cursor).await {
                    Ok(page) => {
                        all.extend(page.items);
                        cursor = page.next;
                    }
                    Err(CatalogError::StaleCursor) if tries < LISTINGS => {
                        tries += 1;
                        continue 'again;
                    }
                    Err(error) => return Err(error),
                }
                if cursor.is_none() {
                    return Ok(all);
                }
            }
        }
    }

    async fn properties(
        &self,
        request: &Request,
        names: &[String],
        found: &Found,
    ) -> Result<String, u16> {
        let deep = match request.header("Depth")? {
            Some("0") => false,
            Some("1") => true,
            // The whole archive in one answer: a server may refuse it.
            _ => return Err(403),
        };
        let mut body = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">\n",
        );
        let mut path = String::from("/");
        for (index, name) in names.iter().enumerate() {
            if index > 0 {
                path.push('/');
            }
            escape(&mut path, name);
        }
        let parent = match found {
            Found::Root => {
                describe(&mut body, &path, None);
                Some(self.root)
            }
            Found::Entry(entry) => {
                let folder = entry.node.kind == NodeKind::Directory;
                if folder {
                    path.push('/');
                }
                describe(&mut body, &path, Some(entry));
                folder.then_some(entry.node.id)
            }
        };
        if let Some(parent) = parent.filter(|_| deep) {
            for entry in self.children(parent).await.map_err(|_| 503_u16)? {
                let Some(name) = &entry.node.name else {
                    continue;
                };
                let mut own = path.clone();
                escape(&mut own, name.as_str());
                if entry.node.kind == NodeKind::Directory {
                    own.push('/');
                }
                describe(&mut body, &own, Some(&entry));
            }
        }
        body.push_str("</D:multistatus>\n");
        Ok(body)
    }
}

/// One entry of a listing. `path` is already escaped, and has none of the
/// characters that mean something in XML.
fn describe(body: &mut String, path: &str, entry: Option<&NodeEntry>) {
    let _ = write!(
        body,
        "<D:response><D:href>{path}</D:href><D:propstat><D:prop>"
    );
    if let Some(name) = entry.and_then(|entry| entry.node.name.as_ref()) {
        body.push_str("<D:displayname>");
        for one in name.as_str().chars() {
            match one {
                '&' => body.push_str("&amp;"),
                '<' => body.push_str("&lt;"),
                '>' => body.push_str("&gt;"),
                // Allowed in a name, but not in XML.
                '\u{fffe}' | '\u{ffff}' => body.push('\u{fffd}'),
                one => body.push(one),
            }
        }
        body.push_str("</D:displayname>");
    }
    match entry {
        Some(entry) if entry.node.kind == NodeKind::File => {
            let _ = write!(
                body,
                "<D:resourcetype/><D:getcontentlength>{}</D:getcontentlength>",
                entry.size.unwrap_or(0)
            );
            if let Some(version) = entry.current_version_id {
                let _ = write!(body, "<D:getetag>\"{version}\"</D:getetag>");
            }
            if let Some(date) = entry.uploaded_at.as_deref().and_then(http_date) {
                let _ = write!(body, "<D:getlastmodified>{date}</D:getlastmodified>");
            }
        }
        _ => body.push_str("<D:resourcetype><D:collection/></D:resourcetype>"),
    }
    body.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>\n");
}

/// What a client sends for `password`.
fn authorization(password: &str) -> String {
    format!("Basic {}", encode(format!("{USER}:{password}").as_bytes()))
}

/// Base64.
const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(super) fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .chain([0, 0].iter())
            .take(3)
            .fold(0_u32, |n, b| n << 8 | u32::from(*b));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(SET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `2026-11-07T10:00:00Z` as HTTP writes it.
fn http_date(text: &str) -> Option<String> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<usize>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let time = text.get(11..19)?;
    let months = [
        ("Jan", 0),
        ("Feb", 3),
        ("Mar", 2),
        ("Apr", 5),
        ("May", 0),
        ("Jun", 3),
        ("Jul", 5),
        ("Aug", 1),
        ("Sep", 4),
        ("Oct", 6),
        ("Nov", 2),
        ("Dec", 4),
    ];
    let (name, shift) = months.get(month.checked_sub(1)?)?;
    let y = if month < 3 {
        year.checked_sub(1)?
    } else {
        year
    };
    let week = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let weekday = week[(y + y / 4 - y / 100 + y / 400 + shift + day) % 7];
    Some(format!("{weekday}, {day:02} {name} {year} {time} GMT"))
}

/// The names in the path of a request.
fn names(path: &str) -> Option<Vec<String>> {
    let path = path.strip_prefix('/')?;
    path.split('/')
        .filter(|name| !name.is_empty())
        .map(unescape)
        .collect()
}

fn unescape(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let digit = |byte: u8| char::from(byte).to_digit(16);
        let [high, low, tail @ ..] = rest else {
            return None;
        };
        bytes.push(u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()?);
        rest = tail;
    }
    String::from_utf8(bytes).ok()
}

fn escape(path: &mut String, name: &str) {
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            path.push(char::from(byte));
        } else {
            let _ = write!(path, "%{byte:02X}");
        }
    }
}

const COMMON: &str =
    "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n";

async fn refuse(to: &mut (impl AsyncWrite + Unpin), status: u16) -> io::Result<()> {
    let more = match status {
        401 => "WWW-Authenticate: Basic realm=\"GramVault\", charset=\"UTF-8\"\r\n",
        405 => "Allow: OPTIONS, PROPFIND, GET, HEAD\r\n",
        _ => "",
    };
    respond(to, status, more, "").await
}

async fn respond(
    to: &mut (impl AsyncWrite + Unpin),
    status: u16,
    more: &str,
    body: &str,
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        207 => "Multi-Status",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        _ => "Service Unavailable",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n{COMMON}{more}Content-Length: {}\r\n\r\n",
        body.len()
    );
    to.write_all(head.as_bytes()).await?;
    to.write_all(body.as_bytes()).await?;
    to.shutdown().await
}

#[cfg(test)]
mod tests;
