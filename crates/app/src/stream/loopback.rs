//! The bytes of the player's file over HTTP on 127.0.0.1, for a web view
//! that plays media from nowhere else (WebKitGTK).
//!
//! A server lives for one opened file, on a port of its own: only programs
//! of this PC reach it, and only who knows the token gets anything. The
//! `Host` must be its own address, so that a web page cannot get there under
//! another name, and no other origin is allowed to read an answer.

use super::serve::{Found, PIECE, Player, asked, error_status};
use super::{Source, StreamError};
use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

/// Longer than any request of a media element.
pub(super) const MAX_REQUEST: usize = 16 * 1024;
pub(super) const REQUEST_LIMIT: Duration = Duration::from_secs(2);
/// A media element keeps one or two connections; the others are for what
/// else on this PC may knock.
pub(super) const MAX_CONNECTIONS: usize = 32;
/// Handed to the connection at a time: what a slow reader can still get once
/// the file is closed.
const SLICE: usize = 64 * 1024;
/// Between two looks at whether the file is still open.
const LOOK: Duration = Duration::from_millis(500);

/// A port of this PC, taken before the file is opened: without one there is
/// nothing to open it for.
pub async fn listen() -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .inspect_err(|error| tracing::warn!(event = "loopback_not_served", error = %error))
}

/// Serves the file `player` offers as `token`, until it is closed. Returns
/// its address.
pub fn serve<S: Source + 'static>(
    listener: TcpListener,
    player: Player<S>,
    token: String,
) -> io::Result<String> {
    let host = listener.local_addr()?.to_string();
    let address = format!("http://{host}/{token}");
    tokio::spawn(async move {
        // Dropped at the end, with the answers under way.
        let mut answers = JoinSet::new();
        let mut look = tokio::time::interval(LOOK);
        loop {
            tokio::select! {
                _ = look.tick() => if !player.is(&token) { break },
                Some(_) = answers.join_next() => {}
                connection = listener.accept(), if answers.len() < MAX_CONNECTIONS => match connection {
                    Ok((mut connection, _)) => {
                        let (player, host) = (player.clone(), host.clone());
                        answers.spawn(async move {
                            let (from, to) = connection.split();
                            // An element that seeks just hangs up.
                            let _ = answer(&player, &host, from, to).await;
                        });
                    }
                    // Out of file handles, or a client already gone.
                    Err(_) => tokio::time::sleep(LOOK).await,
                },
            }
        }
    });
    Ok(address)
}

/// What matters of a request.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Asked {
    pub path: String,
    pub range: Option<String>,
}

/// One request and its answer; the connection is not used again.
async fn answer<S: Source>(
    player: &Player<S>,
    host: &str,
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let request = tokio::time::timeout(REQUEST_LIMIT, read_request(&mut from))
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
    let asked = match parse(&request, host) {
        Ok(asked) => asked,
        Err(status) => return refuse(&mut to, status, "").await,
    };
    let body = send(player, &asked, &mut to);
    // The element hangs up when it seeks: what it asked is not wanted then,
    // and must not go on deciding where the download is.
    let gone = async {
        let mut rest = [0; 64];
        while from.read(&mut rest).await.is_ok_and(|count| count > 0) {}
    };
    tokio::select! {
        sent = body => sent,
        () = gone => Ok(()),
    }
}

async fn read_request(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        if request.len() >= MAX_REQUEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut some = [0; 1024];
        let count = from.read(&mut some).await?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        request.extend_from_slice(&some[..count]);
    }
    Ok(request)
}

/// The status to refuse it with, if it is not for us.
fn parse(request: &[u8], host: &str) -> Result<Asked, u16> {
    let text = std::str::from_utf8(request).map_err(|_| 400_u16)?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path, version) = (first.next(), first.next(), first.next());
    let (Some(path), Some("HTTP/1.1" | "HTTP/1.0"), None) = (path, version, first.next()) else {
        return Err(400);
    };
    let headers: Vec<(&str, &str)> = lines.filter_map(|line| line.split_once(':')).collect();
    let header = |name: &str| {
        let mut all = headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let value = all.next().map(|(_, value)| value.trim());
        // Twice the same header: whoever sent it, not a media element.
        if all.next().is_some() {
            Err(400_u16)
        } else {
            Ok(value)
        }
    };
    if header("Host")? != Some(host) {
        return Err(403);
    }
    if method != Some("GET") {
        return Err(405);
    }
    Ok(Asked {
        path: path.to_owned(),
        range: header("Range")?.map(str::to_owned),
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        410 => "Gone",
        416 => "Range Not Satisfiable",
        502 => "Bad Gateway",
        _ => "Gateway Timeout",
    }
}

const COMMON: &str = "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: cross-origin\r\nConnection: close\r\n";

async fn refuse(to: &mut (impl AsyncWrite + Unpin), status: u16, more: &str) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\n{COMMON}{more}Content-Length: 0\r\n\r\n",
        reason(status)
    );
    to.write_all(head.as_bytes()).await?;
    to.shutdown().await
}

/// Everything asked, a piece at a time: the element takes them as it plays,
/// and holds the others back.
pub(super) async fn send<S: Source>(
    player: &Player<S>,
    asked_for: &Asked,
    to: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let Some(Found {
        token,
        media,
        reader,
    }) = player.find(&asked_for.path)
    else {
        return refuse(to, 404, "").await;
    };
    let size = reader.size();
    let Some((first, last)) = asked(asked_for.range.as_deref(), size) else {
        let whole = format!("Content-Range: bytes */{size}\r\n");
        return refuse(to, 416, &whole).await;
    };
    let mut at = first;
    while at <= last {
        let read = reader.read(at, PIECE.min(last - at + 1)).await;
        let read = if player.note(&token, read.as_ref().err().copied()) {
            read
        } else {
            Err(StreamError::Revoked)
        };
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(error) if at == first => return refuse(to, error_status(error), "").await,
            // Too late for a status: the length says it is not all.
            Err(_) => return Ok(()),
        };
        if at == first {
            let status = if asked_for.range.is_some() { 206 } else { 200 };
            let mut head = format!(
                "HTTP/1.1 {status} {}\r\n{COMMON}Content-Type: {media}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n",
                reason(status),
                last - first + 1,
            );
            if status == 206 {
                head += &format!("Content-Range: bytes {first}-{last}/{size}\r\n");
            }
            head += "\r\n";
            to.write_all(head.as_bytes()).await?;
        }
        at += bytes.len() as u64;
        for slice in bytes.chunks(SLICE) {
            if !player.is(&token) {
                return Ok(());
            }
            to.write_all(slice).await?;
        }
    }
    to.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fake;
    use super::*;
    use tokio::net::TcpStream;

    const MIB: u64 = 1024 * 1024;

    async fn open(size: u64) -> (Fake, Player<Fake>, String, String) {
        let fake = Fake::new(size, 4);
        let player = Player::default();
        let token = player.offer(fake.reader(), "Film.mp4");
        let address = serve(listen().await.unwrap(), player.clone(), token.clone()).unwrap();
        let (host, path) = address
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/'))
            .unwrap();
        assert!(host.starts_with("127.0.0.1:") && path == token);
        (fake, player, host.to_owned(), token)
    }

    async fn ask(host: &str, request: &str) -> (String, Vec<u8>) {
        let mut connection = TcpStream::connect(host).await.unwrap();
        connection.write_all(request.as_bytes()).await.unwrap();
        let mut all = Vec::new();
        connection.read_to_end(&mut all).await.unwrap();
        let end = all.windows(4).position(|four| four == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(all[..end].to_vec()).unwrap();
        (head, all[end + 4..].to_vec())
    }

    #[tokio::test]
    async fn a_whole_range_is_sent_in_one_answer() {
        let (fake, _player, host, token) = open(5 * MIB + 7).await;
        let get = |range: &str| format!("GET /{token} HTTP/1.1\r\nhost: {host}\r\n{range}\r\n");
        let (head, body) = ask(&host, &get("")).await;
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(head.contains("Content-Type: video/mp4"));
        assert!(!head.to_lowercase().contains("access-control"));
        assert_eq!(body, fake.at(0, 5 * MIB + 7));
        let (head, body) = ask(&host, &get(&format!("Range: bytes={MIB}-\r\n"))).await;
        let (first, last, size) = (MIB, 5 * MIB + 6, 5 * MIB + 7);
        assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
        assert!(head.contains(&format!("Content-Range: bytes {first}-{last}/{size}")));
        assert_eq!(body, fake.at(MIB, 4 * MIB + 7));
        let (head, body) = ask(&host, &get("Range: bytes=900000000-\r\n")).await;
        assert!(head.starts_with("HTTP/1.1 416 ") && body.is_empty());
        assert!(head.contains(&format!("Content-Range: bytes */{size}")));
    }

    #[tokio::test]
    async fn only_the_player_gets_anything() {
        let (_fake, _player, host, token) = open(MIB).await;
        let port = host.split_once(':').unwrap().1;
        for (request, status) in [
            (format!("GET /other HTTP/1.1\r\nHost: {host}\r\n\r\n"), 404),
            (format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"), 404),
            // Another name for this address, as a web page would use.
            (
                format!("GET /{token} HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n"),
                403,
            ),
            (
                format!("GET /{token} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"),
                403,
            ),
            (format!("GET /{token} HTTP/1.1\r\n\r\n"), 403),
            (
                format!("GET /{token} HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\n\r\n"),
                400,
            ),
            (
                format!("POST /{token} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
                405,
            ),
            (format!("GET /{token}\r\nHost: {host}\r\n\r\n"), 400),
            ("\r\n\r\n".into(), 400),
        ] {
            let (head, body) = ask(&host, &request).await;
            assert!(
                head.starts_with(&format!("HTTP/1.1 {status} ")),
                "{request}{head}"
            );
            assert!(body.is_empty());
        }
    }

    #[tokio::test]
    async fn closing_the_file_ends_the_server_and_its_answers() {
        let (_fake, player, host, token) = open(64 * MIB).await;
        let mut paused = TcpStream::connect(&host).await.unwrap();
        let request = format!("GET /{token} HTTP/1.1\r\nHost: {host}\r\n\r\n");
        paused.write_all(request.as_bytes()).await.unwrap();
        paused.read_exact(&mut [0; 100]).await.unwrap();
        player.withdraw();
        let started = std::time::Instant::now();
        while TcpStream::connect(&host).await.is_ok() {
            assert!(started.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The one that had stopped reading does not get the rest.
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), paused.read_to_end(&mut rest))
            .await
            .unwrap();
        assert!((rest.len() as u64) < 64 * MIB);
    }

    #[tokio::test]
    async fn a_request_hung_up_leaves_the_download_to_the_next() {
        let (fake, _player, host, token) = open(60 * MIB).await;
        let at = |from: u64| {
            format!(
                "GET /{token} HTTP/1.1\r\nHost: {host}\r\nRange: bytes={from}-{}\r\n\r\n",
                from + 999
            )
        };
        for n in 1..20 {
            let mut seek = TcpStream::connect(&host).await.unwrap();
            seek.write_all(at(n * 2 * MIB).as_bytes()).await.unwrap();
        }
        let (head, body) = ask(&host, &at(50 * MIB)).await;
        assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
        assert_eq!(body, fake.at(50 * MIB, 1000));
    }
}
