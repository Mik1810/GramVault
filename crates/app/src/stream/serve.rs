//! What a media element asks and gets, whichever way it reaches us: the
//! window's own protocol on Windows, a loopback server elsewhere.

use super::{Source, StreamError, StreamFile};
use gramvault_telegram::client::Requests;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The bytes of one answer: small enough for the first ones to be shown
/// soon, large enough for a film to go on at its pace.
pub(super) const PIECE: u64 = 512 * 1024;

/// The file open for the player of the window, if any, under an address
/// nobody can guess. Shared with whoever serves its bytes; the session opens
/// and closes it.
pub struct Player<S = Requests>(Arc<Mutex<Option<Playing<S>>>>);

struct Playing<S> {
    token: String,
    media: &'static str,
    reader: Arc<StreamFile<S>>,
    problem: Option<StreamError>,
}

impl<S> Clone for Player<S> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<S> Default for Player<S> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

/// An answer to a media element, in terms of HTTP.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    fn error(status: u16) -> Self {
        Self {
            status,
            headers: vec![("Cache-Control", "no-store".into())],
            body: Vec::new(),
        }
    }
}

/// The file behind an address.
pub(super) struct Found<S> {
    pub token: String,
    pub media: &'static str,
    pub reader: Arc<StreamFile<S>>,
}

/// The HTTP status that says it; the window asks for the reason itself.
pub(super) fn error_status(error: StreamError) -> u16 {
    match error {
        StreamError::Timeout => 504,
        StreamError::Revoked => 410,
        _ => 502,
    }
}

impl<S: Source> Player<S> {
    fn playing(&self) -> MutexGuard<'_, Option<Playing<S>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Offers `reader` under a new address, in place of the one before.
    pub(crate) fn offer(&self, reader: Arc<StreamFile<S>>, name: &str) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        *self.playing() = Some(Playing {
            token: token.clone(),
            media: media_type(name),
            reader,
            problem: None,
        });
        token
    }

    pub(crate) fn withdraw(&self) {
        *self.playing() = None;
    }

    pub(crate) fn is(&self, token: &str) -> bool {
        self.playing().as_ref().is_some_and(|p| p.token == token)
    }

    /// Why reading failed: a media element only says that it did, and not at
    /// all when it had every byte already and they were not the right ones.
    /// None when no read has failed: then the format is to blame.
    pub fn problem(&self, token: &str) -> Option<StreamError> {
        match self.playing().as_ref() {
            Some(playing) if playing.token == token => playing.reader.ended().or(playing.problem),
            _ => Some(StreamError::Revoked),
        }
    }

    pub(super) fn find(&self, path: &str) -> Option<Found<S>> {
        let token = path.trim_start_matches('/');
        let playing = self.playing();
        let playing = playing.as_ref().filter(|playing| playing.token == token)?;
        Some(Found {
            token: playing.token.clone(),
            media: playing.media,
            reader: playing.reader.clone(),
        })
    }

    /// Takes note of how a read went; false when the file was closed
    /// meanwhile. An error is kept when another read then succeeds: they
    /// overlap.
    pub(super) fn note(&self, token: &str, problem: Option<StreamError>) -> bool {
        match self.playing().as_mut() {
            Some(playing) if playing.token == token => {
                playing.problem = problem.or(playing.problem);
                true
            }
            _ => false,
        }
    }

    /// Answers a GET of `/<token>` with the `Range` header given. At
    /// most [`PIECE`] bytes: the element asks for the rest from there.
    pub async fn answer(&self, method: &str, path: &str, range: Option<&str>) -> Answer {
        if method != "GET" {
            return Answer::error(405);
        }
        let Some(Found {
            token,
            media,
            reader,
        }) = self.find(path)
        else {
            return Answer::error(404);
        };
        let size = reader.size();
        let Some((first, last)) = asked(range, size) else {
            let mut answer = Answer::error(416);
            answer
                .headers
                .push(("Content-Range", format!("bytes */{size}")));
            return answer;
        };
        let last = last.min(first + PIECE - 1);
        let read = reader.read(first, last - first + 1).await;
        if !self.note(&token, read.as_ref().err().copied()) {
            return Answer::error(410);
        }
        let body = match read {
            Ok(body) => body,
            Err(error) => return Answer::error(error_status(error)),
        };
        // Fewer at the end of a document: the element asks on from there.
        let last = first + body.len() as u64 - 1;
        Answer {
            status: 206,
            headers: vec![
                ("Content-Type", media.into()),
                ("Content-Length", (last - first + 1).to_string()),
                ("Content-Range", format!("bytes {first}-{last}/{size}")),
                ("Accept-Ranges", "bytes".into()),
                ("Cache-Control", "no-store".into()),
                ("X-Content-Type-Options", "nosniff".into()),
            ],
            body,
        }
    }
}

/// The first and last byte asked, within a file of `size` bytes. Media
/// elements always send one range; without any, it is the whole file.
pub(super) fn asked(range: Option<&str>, size: u64) -> Option<(u64, u64)> {
    let last = size.checked_sub(1)?;
    let Some(range) = range else {
        return Some((0, last));
    };
    let (from, to) = range.trim().strip_prefix("bytes=")?.split_once('-')?;
    let number = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    let (from, to) = match (from, to) {
        ("", tail) => (size.saturating_sub(number(tail).filter(|n| *n > 0)?), last),
        (from, "") => (number(from)?, last),
        (from, to) => (number(from)?, number(to)?.min(last)),
    };
    (from <= to && from <= last).then_some((from, to))
}

/// What the window's media elements are told a file is, from its name.
fn media_type(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map_or("", |(_, end)| end);
    match extension.to_ascii_lowercase().as_str() {
        // QuickTime files mostly hold what MP4 does; under their own type
        // the element would refuse them unread.
        "mp4" | "m4v" | "mov" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fake;
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn header<'a>(answer: &'a Answer, name: &str) -> &'a str {
        answer
            .headers
            .iter()
            .find(|(header, _)| *header == name)
            .map_or("", |(_, value)| value)
    }

    #[test]
    fn ranges_are_read_as_media_elements_write_them() {
        assert_eq!(asked(None, 100), Some((0, 99)));
        assert_eq!(asked(Some("bytes=0-"), 100), Some((0, 99)));
        assert_eq!(asked(Some("bytes=10-19"), 100), Some((10, 19)));
        assert_eq!(asked(Some("bytes=90-500"), 100), Some((90, 99)));
        assert_eq!(asked(Some("bytes=-30"), 100), Some((70, 99)));
        assert_eq!(asked(Some("bytes=-300"), 100), Some((0, 99)));
        for wrong in [
            "bytes=100-",
            "bytes=5-4",
            "bytes=-0",
            "bytes=-",
            "bytes=a-b",
            "bytes=+1-2",
            "bytes=0-1,5-6",
            "items=0-1",
            "",
        ] {
            assert_eq!(asked(Some(wrong), 100), None, "{wrong}");
        }
        assert_eq!(asked(None, 0), None);
    }

    #[tokio::test]
    async fn a_file_is_served_in_pieces_under_its_address_only() {
        let fake = Fake::new(3 * MIB + 7, 8);
        let player = Player::default();
        let token = player.offer(fake.reader(), "Film.MP4");
        let path = format!("/{token}");
        let answer = player.answer("GET", &path, Some("bytes=0-")).await;
        assert_eq!(answer.status, 206);
        assert_eq!(answer.body, fake.at(0, PIECE));
        assert_eq!(header(&answer, "Content-Type"), "video/mp4");
        assert_eq!(
            header(&answer, "Content-Range"),
            format!("bytes 0-{}/{}", PIECE - 1, 3 * MIB + 7)
        );
        let tail = player.answer("GET", &path, Some("bytes=-7")).await;
        assert_eq!(tail.body, fake.at(3 * MIB, 7));
        let past = player.answer("GET", &path, Some("bytes=99999999-")).await;
        assert_eq!(past.status, 416);
        assert_eq!(player.answer("HEAD", &path, None).await.status, 405);
        assert_eq!(player.answer("GET", "/", None).await.status, 404);
        // Another file takes its place: the old address is gone.
        let next = player.offer(fake.reader(), "a.mp3");
        assert!(player.is(&next) && !player.is(&token));
        assert_eq!(player.answer("GET", &path, None).await.status, 404);
        player.withdraw();
        assert_eq!(
            player.answer("GET", &format!("/{next}"), None).await.status,
            404
        );
    }

    #[tokio::test]
    async fn the_window_can_tell_a_failed_read_from_an_unknown_format() {
        let fake = Fake::new(MIB, 8);
        let reader = fake.reader();
        let player = Player::default();
        let token = player.offer(reader.clone(), "a.mp4");
        player.answer("GET", &format!("/{token}"), None).await;
        assert_eq!(player.problem(&token), None);
        reader.revoke();
        let answer = player.answer("GET", &format!("/{token}"), None).await;
        assert_eq!(answer.status, 410);
        assert_eq!(player.problem(&token), Some(StreamError::Revoked));
        assert_eq!(player.problem("other"), Some(StreamError::Revoked));
    }
}
