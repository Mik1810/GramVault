//! The proxy GramVault reaches Telegram through. One is saved, protected as
//! the API credentials are; whether it is in use is saved with it. TDLib
//! remembers proxies of its own, which a logout takes away: the saved one is
//! what counts, and TDLib is told at every start.
//!
//! Requests go straight to TDLib, past the loop of the session: with a proxy
//! that does not answer, that loop may be waiting for the connection.
use crate::live_session::LiveSession;
use crate::user_error::{Code, UserError};
use gramvault_platform::secrets::{ProtectedFile, SecretError, Zeroizing};
use gramvault_telegram::client::Requests;
pub use gramvault_telegram::proxy::{Proxy, ProxyKind};
use gramvault_telegram::proxy::{disable, forget_unused, known};
use gramvault_telegram::requests::{Error, ErrorClass, Request};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

pub const PROXY_FILE: &str = "telegram-proxy.protected";

/// Seconds a proxy has to reach Telegram when it is tried.
const TEST_SECONDS: u32 = 10;
const LOCAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedProxy {
    pub enabled: bool,
    pub proxy: Proxy,
}

fn file(data_root: &Path) -> PathBuf {
    data_root.join(PROXY_FILE)
}

fn storage(error: SecretError) -> UserError {
    let code = match error {
        SecretError::Unsupported => Code::KeyringUnavailable,
        _ => Code::ProxyNotSaved,
    };
    UserError::new(code).detail(error)
}

/// The saved proxy, if any.
pub fn read(data_root: &Path) -> Result<Option<SavedProxy>, UserError> {
    let Some(text) = ProtectedFile::read(&file(data_root)).map_err(storage)? else {
        return Ok(None);
    };
    match serde_json::from_slice::<SavedProxy>(&text) {
        Ok(saved) if saved.proxy.valid() => Ok(Some(saved)),
        _ => Err(storage(SecretError::Protection)),
    }
}

fn store(data_root: &Path, saved: Option<&SavedProxy>) -> Result<(), UserError> {
    let path = file(data_root);
    let Some(saved) = saved else {
        return ProtectedFile::remove(&path).map_err(storage);
    };
    if !saved.proxy.valid() {
        return Err(UserError::new(Code::ProxyInvalid));
    }
    let text = serde_json::to_vec(saved)
        .map(Zeroizing::new)
        .map_err(|_| UserError::new(Code::Unexpected))?;
    ProtectedFile::store(&path, &text).map_err(storage)
}

/// Tries to reach Telegram through `proxy`; the session does not use it.
async fn test(requests: &Requests, proxy: &Proxy) -> Result<(), UserError> {
    let request = proxy
        .test(TEST_SECONDS)
        .map_err(|_| UserError::new(Code::ProxyInvalid))?;
    let limit = Duration::from_secs(u64::from(TEST_SECONDS) + 5);
    let answer = requests.request(request, limit).await;
    answer.map(drop).map_err(|error| {
        let code = match &error {
            Error::Closed => Code::SessionClosed,
            Error::TdLib {
                class: ErrorClass::ProxyCredentials,
                ..
            } => Code::ProxyRefused,
            _ => Code::ProxyNoAnswer,
        };
        UserError::new(code).detail(&error)
    })
}

/// What TDLib is asked for `saved` to be what it connects through.
fn wanted(saved: Option<&SavedProxy>) -> Result<Request, Error> {
    match saved {
        Some(saved) if saved.enabled => saved.proxy.enable(),
        _ => disable(),
    }
}

/// Uses `saved` from now on. TDLib keeps in its database, passwords and all,
/// the proxies it was given: those no longer in use are taken away.
async fn apply(requests: &Requests, saved: Option<&SavedProxy>) -> Result<(), Error> {
    requests.request(wanted(saved)?, LOCAL).await?;
    forget(requests).await;
    Ok(())
}

async fn forget(requests: &Requests) {
    let forgotten = async {
        let list = requests.request(known()?, LOCAL).await?;
        for request in forget_unused(list.payload())? {
            requests.request(request, LOCAL).await?;
        }
        Ok::<(), Error>(())
    };
    if let Err(error) = forgotten.await {
        tracing::warn!(event = "proxies_not_forgotten", error = %error);
    }
}

/// How to reach TDLib past the session's loop, while a session runs. Held
/// while the proxy is written and told to TDLib, so that a session starting
/// meanwhile never uses the previous one.
#[derive(Clone, Default)]
pub struct ProxyLine(Arc<tokio::sync::Mutex<Option<Requests>>>);

impl ProxyLine {
    /// For a session just opened, before it gives TDLib its parameters. When
    /// the saved proxy cannot be read the session must not go on: it would
    /// connect directly.
    pub async fn open(&self, live: &LiveSession, data_root: &Path) -> Result<(), UserError> {
        if let Some(requests) = live.reader_requests() {
            tokio::spawn(self.begin(requests, data_root).await?);
        }
        Ok(())
    }

    /// Asks for the saved proxy before the session gives TDLib its
    /// parameters, so that not even the first connection goes another way:
    /// what is asked before them is answered after them, but in order. The
    /// future returned does the rest, beside the session.
    async fn begin(
        &self,
        requests: Requests,
        data_root: &Path,
    ) -> Result<impl Future<Output = ()> + Send + 'static, UserError> {
        let mut line = self.0.lock().await;
        let request = wanted(read(data_root)?.as_ref())?;
        let asker = requests.clone();
        let mut asked = Box::pin(async move { asker.request(request, LOCAL).await });
        // The first look at it puts the request in the queue.
        let first = std::future::poll_fn(|context| {
            Poll::Ready(match asked.as_mut().poll(context) {
                Poll::Ready(answer) => Some(answer),
                Poll::Pending => None,
            })
        })
        .await;
        *line = Some(requests.clone());
        drop(line);
        let (line, data_root) = (self.clone(), data_root.to_owned());
        Ok(async move {
            let mut answer = match first {
                Some(answer) => answer,
                None => asked.await,
            }
            .map(drop);
            // Asked again until it is so, for what is saved by then.
            while let Err(error) = &answer {
                if matches!(error, Error::Closed) {
                    return;
                }
                tracing::warn!(event = "proxy_not_applied", error = %error);
                tokio::time::sleep(Duration::from_secs(1)).await;
                let _held = line.0.lock().await;
                match read(&data_root) {
                    Ok(saved) => answer = apply(&requests, saved.as_ref()).await,
                    Err(_) => return,
                }
                if answer.is_ok() {
                    return;
                }
            }
            let _held = line.0.lock().await;
            forget(&requests).await;
        })
    }

    /// The session is over. Not to be called from async code.
    pub fn close(&self) {
        *self.0.blocking_lock() = None;
    }

    /// Whether `proxy` reaches Telegram. Without a session there is nothing
    /// to try it with: it is taken as it is.
    pub async fn test(&self, proxy: &Proxy) -> Result<(), UserError> {
        if !proxy.valid() {
            return Err(UserError::new(Code::ProxyInvalid));
        }
        let requests = self.0.lock().await.clone();
        match requests {
            Some(requests) => test(&requests, proxy).await,
            None => Ok(()),
        }
    }

    /// Saves the proxy, or takes it away, and has the session use it at once.
    pub async fn set(&self, data_root: &Path, saved: Option<&SavedProxy>) -> Result<(), UserError> {
        let line = self.0.lock().await;
        change(line.as_ref(), data_root, saved).await
    }

    /// Turns the saved proxy on or off.
    pub async fn enable(&self, data_root: &Path, enabled: bool) -> Result<(), UserError> {
        let line = self.0.lock().await;
        match read(data_root)? {
            Some(saved) => {
                let saved = SavedProxy { enabled, ..saved };
                change(line.as_ref(), data_root, Some(&saved)).await
            }
            None => Ok(()),
        }
    }
}

async fn change(
    line: Option<&Requests>,
    data_root: &Path,
    saved: Option<&SavedProxy>,
) -> Result<(), UserError> {
    let before = read(data_root);
    store(data_root, saved)?;
    let Some(requests) = line else {
        return Ok(());
    };
    match apply(requests, saved).await {
        // The next session reads it.
        Ok(()) | Err(Error::Closed) => Ok(()),
        // What is saved must be what is used: back to the previous one.
        Err(error) => {
            if let Ok(before) = before {
                store(data_root, before.as_ref())?;
                let _ = apply(requests, before.as_ref()).await;
            }
            Err(error.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gramvault_telegram::client::testing::{self, Wire};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    fn socks(enabled: bool) -> SavedProxy {
        SavedProxy {
            enabled,
            proxy: Proxy {
                server: "127.0.0.1".into(),
                port: 1080,
                kind: ProxyKind::Socks5 {
                    username: "anna".into(),
                    password: "private-word".into(),
                },
            },
        }
    }

    /// A TDLib with an old proxy in its list; `test` is what a trial answers.
    async fn telegram(
        test: Value,
    ) -> (
        gramvault_telegram::client::Client,
        impl Sized,
        Arc<Mutex<Vec<Value>>>,
    ) {
        let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = asked.clone();
        let answer = move |request: Value| {
            log.lock().unwrap().push(request.clone());
            vec![match request["@type"].as_str().unwrap() {
                "close" => json!({"@type":"updateAuthorizationState",
                    "authorization_state":{"@type":"authorizationStateClosed"}}),
                "testProxy" => test.clone(),
                "getProxies" => json!({"@type":"addedProxies","proxies":[
                    {"id":4,"is_enabled":false},{"id":5,"is_enabled":true}]}),
                "addProxy" => json!({"@type":"addedProxy","id":5}),
                _ => json!({"@type":"ok"}),
            }]
        };
        let sink = crate::driver::QuietSink;
        let (client, updates) = testing::open(Wire::default(), answer, sink).await.unwrap();
        (client, updates, asked)
    }

    fn kinds(asked: &Mutex<Vec<Value>>) -> Vec<String> {
        let asked = asked.lock().unwrap();
        let kind = |request: &Value| request["@type"].as_str().unwrap().to_owned();
        asked.iter().map(kind).collect()
    }

    #[tokio::test]
    async fn the_saved_proxy_is_used_and_the_old_ones_forgotten() {
        let (client, _updates, asked) = telegram(json!({"@type":"ok"})).await;
        let requests = client.requests(1);
        apply(&requests, Some(&socks(true))).await.unwrap();
        assert_eq!(kinds(&asked), ["addProxy", "getProxies", "removeProxy"]);
        {
            let asked = asked.lock().unwrap();
            assert_eq!(asked[0]["enable"], true);
            assert_eq!(asked[0]["proxy"]["type"]["username"], "anna");
            assert_eq!(asked[2]["proxy_id"], 4);
        }
        // Off, or none at all: the direct connection.
        for saved in [Some(socks(false)), None] {
            asked.lock().unwrap().clear();
            apply(&requests, saved.as_ref()).await.unwrap();
            assert_eq!(kinds(&asked)[0], "disableProxy");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn at_the_start_it_is_asked_for_before_anything_else() {
        let root = tempfile::tempdir().unwrap();
        store(root.path(), Some(&socks(true))).unwrap();
        let (client, _updates, asked) = telegram(json!({"@type":"ok"})).await;
        let line = ProxyLine::default();
        let rest = line.begin(client.requests(1), root.path()).await.unwrap();
        let parameters = Request::new(json!({"@type":"setTdlibParameters"})).unwrap();
        client.request(parameters, LOCAL).await.unwrap();
        rest.await;
        let kinds = kinds(&asked);
        assert_eq!(kinds[..2], ["addProxy", "setTdlibParameters"]);
        assert_eq!(kinds.last().unwrap(), "removeProxy");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_session_does_not_go_on_without_a_proxy_it_cannot_read() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(file(root.path()), b"broken").unwrap();
        let (client, _updates, asked) = telegram(json!({"@type":"ok"})).await;
        let line = ProxyLine::default();
        let refused = line.begin(client.requests(1), root.path()).await;
        assert_eq!(refused.err().unwrap().code, Code::ProxyNotSaved);
        assert!(asked.lock().unwrap().is_empty());
        // Taking it away is the way out.
        line.set(root.path(), None).await.unwrap();
        assert!(line.begin(client.requests(1), root.path()).await.is_ok());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn what_telegram_refuses_leaves_the_previous_proxy() {
        let root = tempfile::tempdir().unwrap();
        store(root.path(), Some(&socks(false))).unwrap();
        let answer = |request: Value| {
            vec![match request["@type"].as_str().unwrap() {
                "addProxy" => json!({"@type":"error","code":400,"message":"No"}),
                "getProxies" => json!({"@type":"addedProxies","proxies":[]}),
                _ => json!({"@type":"ok"}),
            }]
        };
        let sink = crate::driver::QuietSink;
        let (client, _updates) = testing::open(Wire::default(), answer, sink).await.unwrap();
        let line = ProxyLine::default();
        line.begin(client.requests(1), root.path())
            .await
            .unwrap()
            .await;
        assert!(line.enable(root.path(), true).await.is_err());
        assert_eq!(read(root.path()).unwrap(), Some(socks(false)));
    }

    #[tokio::test]
    async fn a_trial_tells_a_refused_password_from_no_answer() {
        let error = |message: &str| json!({"@type":"error","code":400,"message":message});
        let cases = [
            (json!({"@type":"ok"}), None),
            (
                error("Wrong username or password"),
                Some(Code::ProxyRefused),
            ),
            (error("Connection closed"), Some(Code::ProxyNoAnswer)),
        ];
        for (answer, code) in cases {
            let (client, _updates, asked) = telegram(answer).await;
            let outcome = test(&client.requests(1), &socks(true).proxy).await;
            assert_eq!(outcome.err().map(|error| error.code), code);
            // Nothing is used yet.
            assert_eq!(kinds(&asked), ["testProxy"]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn it_is_kept_encrypted_and_can_be_taken_away() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(read(root.path()).unwrap(), None);
        store(root.path(), Some(&socks(false))).unwrap();
        assert_eq!(read(root.path()).unwrap(), Some(socks(false)));
        let bytes = std::fs::read(file(root.path())).unwrap();
        for secret in ["private-word", "anna", "127.0.0.1"] {
            let found = bytes.windows(secret.len());
            assert!(!found.into_iter().any(|part| part == secret.as_bytes()));
        }
        std::fs::write(file(root.path()), b"broken").unwrap();
        assert_eq!(read(root.path()).unwrap_err().code, Code::ProxyNotSaved);
        store(root.path(), None).unwrap();
        store(root.path(), None).unwrap();
        assert_eq!(read(root.path()).unwrap(), None);
    }

    #[test]
    fn what_telegram_would_refuse_is_never_saved() {
        let root = tempfile::tempdir().unwrap();
        let mut bad = socks(true);
        bad.proxy.port = 0;
        let refused = store(root.path(), Some(&bad)).unwrap_err();
        assert_eq!(refused.code, Code::ProxyInvalid);
        assert!(!file(root.path()).exists());
    }
}
