//! One GramVault per data folder on Linux, as `background` does on Windows.
//! A later launch asks the running GramVault, over a Unix socket in the
//! user's private runtime folder, to show its window, and ends. A GramVault
//! that is closing (its window gone, TDLib still shutting down for up to
//! `LIVE_SHUTDOWN`) answers so: the new launch waits for it to end and then
//! starts, instead of finding the profile still in use. `--quit` asks the
//! running GramVault to quit cleanly and waits for it.
#![cfg_attr(not(feature = "desktop-ui"), allow(dead_code))]
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Set once this GramVault starts closing: later launches wait for it.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// How long one exchange may take before the other side counts as gone.
const ANSWER: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Show,
    Quit,
}

impl Request {
    fn word(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Quit => "quit",
        }
    }
}

const OK: &str = "ok";
const CLOSING_WORD: &str = "closing";

/// The socket of the GramVault running on `data_root`, in the runtime folder
/// only its user can open. None without such a folder: then every launch
/// runs on its own, as before, and the profile lock still protects the data.
pub fn socket_path(runtime: Option<&Path>, data_root: Option<&Path>) -> Option<PathBuf> {
    let runtime = runtime.filter(|dir| dir.is_absolute())?;
    // FNV-1a: the same value in every build, unlike std's hasher.
    let text = data_root
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    Some(runtime.join(format!("gramvault-{hash:016x}.sock")))
}

fn this_socket(data_root: Option<&Path>) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    socket_path(runtime.as_deref(), data_root)
}

/// What the running GramVault said: its word and its process id, or None
/// when none answers.
fn ask(socket: &Path, request: Request) -> Option<(String, Option<u32>)> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(ANSWER)).ok()?;
    stream.set_write_timeout(Some(ANSWER)).ok()?;
    writeln!(stream, "{}", request.word()).ok()?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).ok()?;
    Some(parse_answer(&answer))
}

/// "ok 1234" or "closing 1234": the word, then the answering process.
fn parse_answer(answer: &str) -> (String, Option<u32>) {
    let mut parts = answer.split_whitespace();
    let word = parts.next().unwrap_or_default().to_owned();
    (word, parts.next().and_then(|pid| pid.parse().ok()))
}

/// Whether the process `pid` still exists.
fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// True when another GramVault on this data folder now shows its window and
/// this launch should end. One that is closing is waited for, up to `wait`;
/// then this launch runs.
pub fn hand_over_at(socket: &Path, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        match ask(socket, Request::Show) {
            Some((word, _)) if word == OK => return true,
            Some((word, _)) if word == CLOSING_WORD && Instant::now() < deadline => {
                std::thread::sleep(POLL)
            }
            _ => return false,
        }
    }
}

pub fn hand_over(data_root: Option<&Path>, wait: Duration) -> bool {
    this_socket(data_root).is_some_and(|socket| hand_over_at(&socket, wait))
}

/// How `--quit` ended, as the process exit code (the same as on Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quit {
    Closed = 0,
    NotRunning = 2,
    StillRunning = 3,
}

pub fn quit_at(socket: &Path, wait: Duration) -> Quit {
    let Some((_, pid)) = ask(socket, Request::Quit) else {
        return Quit::NotRunning;
    };
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        // The process that answered, not the socket: a GramVault started
        // meanwhile may already answer on the same socket.
        let gone = match pid {
            Some(pid) => !alive(pid),
            None => UnixStream::connect(socket).is_err(),
        };
        if gone {
            return Quit::Closed;
        }
        std::thread::sleep(POLL);
    }
    Quit::StillRunning
}

pub fn quit_running(data_root: Option<&Path>, wait: Duration) -> Quit {
    this_socket(data_root).map_or(Quit::NotRunning, |socket| quit_at(&socket, wait))
}

/// From now on later launches wait for this GramVault to end.
pub fn closing() {
    CLOSING.store(true, Ordering::SeqCst);
}

/// Answers later launches on `socket`: `act` runs for each request while this
/// GramVault is not closing. A socket left by a GramVault that ended without
/// removing it is replaced (nothing answered on it: see `hand_over`).
pub fn serve_at(
    socket: &Path,
    closing: &'static AtomicBool,
    act: impl Fn(Request) + Send + 'static,
) -> std::io::Result<()> {
    if UnixStream::connect(socket).is_err() {
        let _ = std::fs::remove_file(socket);
    }
    let listener = UnixListener::bind(socket)?;
    std::thread::Builder::new()
        .name("gramvault-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(ANSWER));
                let _ = stream.set_write_timeout(Some(ANSWER));
                let mut line = String::new();
                let mut reader = BufReader::new(&stream);
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let request = match line.trim() {
                    "show" => Request::Show,
                    "quit" => Request::Quit,
                    _ => continue,
                };
                let closing = closing.load(Ordering::SeqCst);
                let word = if closing { CLOSING_WORD } else { OK };
                let _ = writeln!(&stream, "{word} {}", std::process::id());
                if !closing {
                    act(request);
                }
            }
        })?;
    Ok(())
}

/// Listens for later launches of this data folder: shows the window, or quits.
#[cfg(feature = "desktop-ui")]
pub fn listen(app: tauri::AppHandle, data_root: Option<&Path>) {
    use tauri::Manager;
    let Some(socket) = this_socket(data_root) else {
        return;
    };
    let served = serve_at(&socket, &CLOSING, move |request| {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || match request {
            Request::Show => {
                if let Some(window) = handle.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                    // Wayland lets no application take the focus by itself:
                    // the taskbar then marks the window instead.
                    if !window.is_focused().unwrap_or(false) {
                        let _ = window
                            .request_user_attention(Some(tauri::UserAttentionType::Informational));
                    }
                }
            }
            // The same clean exit as closing the window.
            Request::Quit => handle.exit(0),
        });
    });
    if let Err(error) = served {
        eprintln!("gramvault: single instance socket: {error}");
    }
}

/// Removes this GramVault's socket once it has closed.
pub fn finished(data_root: Option<&Path>) {
    if let Some(socket) = this_socket(data_root) {
        let _ = std::fs::remove_file(socket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn leak(value: bool) -> &'static AtomicBool {
        Box::leak(Box::new(AtomicBool::new(value)))
    }

    #[test]
    fn each_data_folder_has_its_own_socket_in_the_runtime_folder() {
        let runtime = Path::new("/run/user/1000");
        let installed = socket_path(
            Some(runtime),
            Some(Path::new("/home/me/.local/share/gramvault")),
        );
        let dev = socket_path(
            Some(runtime),
            Some(Path::new("/repo/.local/live-vault/data")),
        );
        assert_ne!(installed, dev);
        let installed = installed.unwrap();
        assert!(installed.starts_with(runtime));
        assert!(installed.to_string_lossy().ends_with(".sock"));
        assert_eq!(socket_path(None, None), None);
        assert_eq!(socket_path(Some(Path::new("relative")), None), None);
    }

    #[test]
    fn a_later_launch_hands_over_to_the_running_one() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("g.sock");
        assert!(!hand_over_at(&socket, Duration::ZERO), "nothing runs yet");
        let (sender, received) = mpsc::channel();
        serve_at(&socket, leak(false), move |request| {
            sender.send(request).unwrap()
        })
        .unwrap();
        assert!(hand_over_at(&socket, Duration::ZERO));
        assert_eq!(received.recv_timeout(ANSWER).unwrap(), Request::Show);
    }

    #[test]
    fn a_closing_one_is_waited_for_and_never_asked_to_show() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("g.sock");
        let (sender, received) = mpsc::channel();
        serve_at(&socket, leak(true), move |request| {
            sender.send(request).unwrap()
        })
        .unwrap();
        let started = Instant::now();
        assert!(!hand_over_at(&socket, Duration::from_millis(500)));
        assert!(started.elapsed() >= Duration::from_millis(500));
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn a_socket_left_behind_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("g.sock");
        drop(UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        assert!(!hand_over_at(&socket, Duration::ZERO));
        assert_eq!(quit_at(&socket, Duration::ZERO), Quit::NotRunning);
        serve_at(&socket, leak(false), |_| {}).unwrap();
        assert!(hand_over_at(&socket, Duration::ZERO));
    }

    #[test]
    fn answers_carry_the_process_that_gave_them() {
        assert_eq!(parse_answer("ok 4321\n"), ("ok".into(), Some(4321)));
        assert_eq!(parse_answer("closing 7"), ("closing".into(), Some(7)));
        assert_eq!(parse_answer("ok"), ("ok".into(), None));
        assert!(alive(std::process::id()));
        assert!(!alive(u32::MAX));
    }

    #[test]
    fn quit_reports_a_process_that_keeps_running() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("g.sock");
        let (sender, received) = mpsc::channel();
        serve_at(&socket, leak(false), move |request| {
            sender.send(request).unwrap()
        })
        .unwrap();
        assert_eq!(
            quit_at(&socket, Duration::from_millis(300)),
            Quit::StillRunning
        );
        assert_eq!(received.recv_timeout(ANSWER).unwrap(), Request::Quit);
    }
}
