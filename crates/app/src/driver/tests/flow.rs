//! The whole driver over a scripted Telegram: what is answered, how many
//! times and in what order (#123).
use super::telegram::{CHAT, Telegram};
use super::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

#[derive(Debug, Clone)]
enum Said {
    State(Box<Snapshot>),
    /// With how many documents had been sent by then.
    Finished(u32, usize, Result<Value, UserError>),
    /// The name the reply came with.
    Label(u32, &'static str),
    Changed,
    Background(&'static str, usize),
}

#[derive(Clone)]
struct Log {
    said: Rc<RefCell<Vec<Said>>>,
    telegram: Telegram,
}

impl Log {
    fn say(&self, said: Said) {
        self.said.borrow_mut().push(said);
    }
}

impl DriverSink<u32> for Log {
    fn state(&mut self, snapshot: &Snapshot) {
        self.say(Said::State(Box::new(snapshot.clone())));
    }
    fn finished(&mut self, id: u32, label: &'static str, outcome: Result<Value, UserError>) {
        self.said.borrow_mut().insert(0, Said::Label(id, label));
        self.say(Said::Finished(
            id,
            self.telegram.asked("sendMessage"),
            outcome,
        ));
    }
    fn catalog_changed(&mut self) {
        self.say(Said::Changed);
    }
    fn background(&mut self, label: &'static str, outcome: Result<Value, UserError>) {
        let report = outcome.expect("nothing fails by itself in these stories");
        assert!(report.get("error").is_none_or(Value::is_null), "{report}");
        self.say(Said::Background(label, self.telegram.asked("sendMessage")));
    }
}

/// A window: it sends commands and reads what the driver says.
struct Window {
    telegram: Telegram,
    commands: RefCell<Option<mpsc::Sender<(u32, Command)>>>,
    sent: Cell<u32>,
    log: Log,
    labels: RefCell<BTreeMap<u32, &'static str>>,
    root: tempfile::TempDir,
}

/// Longer than any wait of the driver in these tests.
const LIMIT: Duration = Duration::from_secs(60);

impl Window {
    fn send(&self, command: Command) -> u32 {
        let id = self.sent.get() + 1;
        self.sent.set(id);
        self.labels.borrow_mut().insert(id, command.label());
        let commands = self.commands.borrow();
        let commands = commands.as_ref().expect("the window is open");
        assert!(
            commands.try_send((id, command)).is_ok(),
            "the driver is gone"
        );
        id
    }

    async fn until(&self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !done(self) {
            assert!(Instant::now() < deadline, "never happened: {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn replies(&self, id: u32) -> Vec<Result<Value, UserError>> {
        let reply = |said: &Said| match said {
            Said::Finished(of, _, outcome) if *of == id => Some(outcome.clone()),
            _ => None,
        };
        self.log.said.borrow().iter().filter_map(reply).collect()
    }

    async fn reply(&self, id: u32) -> Result<Value, UserError> {
        self.until(&format!("a reply to command {id}"), |window| {
            !window.replies(id).is_empty()
        })
        .await;
        self.replies(id).remove(0)
    }

    async fn ask(&self, command: Command) -> Result<Value, UserError> {
        self.reply(self.send(command)).await
    }

    fn state(&self) -> Snapshot {
        let state = |said: &Said| match said {
            Said::State(snapshot) => Some((**snapshot).clone()),
            _ => None,
        };
        let log = self.log.said.borrow();
        log.iter().rev().find_map(state).expect("a state")
    }

    /// The state follows a reply at the next turn of the loop.
    async fn shown(&self, what: &str, wanted: impl Fn(&Snapshot) -> bool) {
        self.until(what, |window| wanted(&window.state())).await;
    }

    fn background(&self, wanted: &str) -> usize {
        let log = self.log.said.borrow();
        log.iter()
            .filter(|said| matches!(said, Said::Background(label, ..) if *label == wanted))
            .count()
    }

    /// A new archive in the channel, once its first check is over.
    async fn archive(&self) -> VaultId {
        let made = self
            .ask(Command::InitializeChannel { chat_id: CHAT })
            .await
            .unwrap();
        assert_eq!(made["created"], true);
        self.until("the check at opening", |window| {
            window.background(STARTUP_CHECK) == 1
        })
        .await;
        VaultId::from_uuid(self.state().selection.unwrap().vault_id).unwrap()
    }

    /// Uploads a file and gives its node, once confirmed.
    async fn upload(&self, vault: VaultId, name: &str, bytes: &[u8]) -> NodeId {
        let path = self.root.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let paths = vec![path];
        self.ask(Command::ImportPaths {
            paths,
            parent: None,
        })
        .await
        .unwrap();
        let mut node = None;
        self.until("the upload", |window| {
            node = window.node(vault, name);
            node.is_some() && window.state().pending_operations == Some(0)
        })
        .await;
        node.unwrap()
    }

    fn node(&self, vault: VaultId, name: &str) -> Option<NodeId> {
        let paths = gramvault_platform::paths::AppPaths::for_vault(
            &self.data(),
            super::telegram::ACCOUNT,
            vault.as_uuid(),
        )
        .unwrap();
        let reader = gramvault_catalog::CatalogReader::open(&paths.catalog.join("catalog.sqlite3"));
        let tree = reader.unwrap().tree(vault).unwrap();
        let mut nodes = tree.into_iter().map(|entry| entry.node);
        nodes
            .find(|node| {
                node.name
                    .as_ref()
                    .is_some_and(|found| found.as_str() == name)
            })
            .map(|node| node.id)
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.root.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn data(&self) -> PathBuf {
        self.root.path().join("data")
    }

    fn position(&self, what: &str, found: impl Fn(&Said) -> bool) -> usize {
        let log = self.log.said.borrow();
        log.iter()
            .position(found)
            .unwrap_or_else(|| panic!("never said: {what}"))
    }
}

/// Runs `story` against the driver. Leaving it closes the queue, as a window
/// that goes away. Whatever happened, no command had more than one reply.
async fn session(story: impl AsyncFnOnce(&Window)) -> (Exit, Window) {
    let telegram = Telegram::new();
    let root = tempfile::tempdir().unwrap();
    let (sender, mut commands) = mpsc::channel(64);
    let window = Window {
        telegram: telegram.clone(),
        commands: RefCell::new(Some(sender)),
        sent: Cell::new(0),
        labels: RefCell::default(),
        log: Log {
            said: Rc::default(),
            telegram: telegram.clone(),
        },
        root,
    };
    let data = window.data();
    std::fs::create_dir_all(&data).unwrap();
    let mut live = telegram.sign_in(&data, Uuid::new_v4()).await;
    let mut sink = window.log.clone();
    let driver = run(&mut live, &data, &mut commands, &mut sink);
    let told = async {
        story(&window).await;
        window.commands.borrow_mut().take();
    };
    let (exit, ()) = tokio::time::timeout(LIMIT * 2, async { tokio::join!(driver, told) })
        .await
        .expect("the driver ends");
    let exit = exit.unwrap();
    match exit {
        Exit::Close => live.close().await.unwrap(),
        Exit::Logout => live.logout().await.unwrap(),
        Exit::Closed => {}
    }
    let mut replies = BTreeMap::<u32, usize>::new();
    for said in window.log.said.borrow().iter() {
        if let Said::Finished(id, ..) = said {
            *replies.entry(*id).or_default() += 1;
        }
        if let Said::Label(id, label) = said {
            assert_eq!(window.labels.borrow()[id], *label);
        }
    }
    let twice: Vec<_> = replies.iter().filter(|(_, count)| **count > 1).collect();
    assert!(twice.is_empty(), "answered more than once: {twice:?}");
    (exit, window)
}

fn code(outcome: Result<Value, UserError>) -> &'static str {
    outcome.unwrap_err().code.as_str()
}

fn refused(error: CommandError) -> &'static str {
    UserError::from(error).code.as_str()
}

#[tokio::test]
async fn a_file_goes_to_the_channel_and_comes_back() {
    let (exit, window) = session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let destination = Some(window.folder("saved"));
        let command = Command::DownloadFile { node, destination };
        window.ask(command).await.unwrap();
        let destination = window.folder("exported");
        let report = window.ask(Command::ExportVault { destination }).await;
        assert_eq!(report.unwrap()["complete"], true);
    })
    .await;
    assert_eq!(exit, Exit::Close);
    let saved = window.root.path().join("saved").join("a.txt");
    assert_eq!(std::fs::read(saved).unwrap(), b"hello");
}

const CONNECTING: &str = "connectionStateConnecting";
const NO_NETWORK: &str = "connectionStateWaitingForNetwork";
const READY: &str = "connectionStateReady";

impl Window {
    async fn connection(&self, state: &'static str, shown: &str) {
        self.telegram.connection(state);
        self.until(shown, |window| window.state().connection == shown)
            .await;
    }

    /// Starts a download that Telegram keeps waiting.
    async fn held_download(&self, node: NodeId) -> u32 {
        self.telegram.hold_downloads(true);
        let destination = Some(self.folder("saved"));
        let id = self.send(Command::DownloadFile { node, destination });
        self.until("the download going on", |window| {
            window.state().task == Some("download_file")
        })
        .await;
        id
    }

    /// Asks for a checkpoint that Telegram keeps on its way.
    async fn held_checkpoint(&self) -> u32 {
        self.telegram.hold_sends(true);
        let sent = self.telegram.asked("sendMessage");
        let id = self.send(Command::CreateCheckpoint);
        self.until("the checkpoint on its way", |window| {
            window.state().checkpointing && window.telegram.asked("sendMessage") > sent
        })
        .await;
        id
    }

    fn finished(&self, id: u32) -> usize {
        self.position(
            &format!("the end of {id}"),
            |said| matches!(said, Said::Finished(of, ..) if *of == id),
        )
    }
}

#[tokio::test]
async fn commands_that_cannot_run_are_answered_once_and_in_order() {
    let (exit, window) = session(async |window| {
        let long = "x".repeat(MAX_TITLE + 1);
        let bad = window.send(Command::CreateArchive {
            title: long,
            description: None,
            encryption: None,
        });
        let none = window.send(Command::VaultStatus);
        let check = window.send(Command::StopCheck);
        window.reply(check).await.unwrap();
        assert!(window.reply(bad).await.is_err());
        assert_eq!(
            code(window.reply(none).await),
            refused(CommandError::NoVault)
        );
        assert!(window.finished(bad) < window.finished(none));
        assert!(window.finished(none) < window.finished(check));
    })
    .await;
    assert_eq!(exit, Exit::Close);
    assert_eq!(window.telegram.asked("sendMessage"), 0);
}

/// A command shows itself, then ends, and only then the views reload.
#[tokio::test]
async fn an_edit_is_shown_answered_and_then_the_views_reload() {
    session(async |window| {
        window.archive().await;
        let (parent, name) = (None, "Folder".to_owned());
        let id = window.send(Command::CreateFolder { parent, name });
        window.reply(id).await.unwrap();
        let busy = window.position(
            "the command going on",
            |said| matches!(said, Said::State(state) if state.busy == Some("create_folder")),
        );
        let end = window.finished(id);
        assert!(busy < end);
        assert!(matches!(window.log.said.borrow()[end + 1], Said::Changed));
    })
    .await;
}

/// Without a connection a download waits aside: the window is told, and the
/// other commands are answered.
#[tokio::test]
async fn a_download_waits_for_the_connection_and_the_rest_goes_on() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let download = window.held_download(node).await;
        window.connection(CONNECTING, "Connecting").await;
        // Well over two looks at the download.
        tokio::time::sleep(READ_POLL * 3).await;
        window.ask(Command::Transfers).await.unwrap();
        assert_eq!(window.state().connection, "Connecting");
        assert_eq!(window.state().task, Some("download_file"));
        assert!(window.replies(download).is_empty());
        window.connection(READY, "Ready").await;
        window.telegram.hold_downloads(false);
        window.reply(download).await.unwrap();
        window
            .shown("no download", |state| state.task.is_none())
            .await;
    })
    .await;
}

#[tokio::test]
async fn a_download_gives_up_when_the_connection_does_not_come_back() {
    let _patience = super::reads::Patience::of(READ_POLL * 2);
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let download = window.held_download(node).await;
        window.connection(CONNECTING, "Connecting").await;
        assert_eq!(
            code(window.reply(download).await),
            refused(CommandError::Offline)
        );
        // Nor does Telegram go on with it.
        assert_eq!(window.telegram.asked("cancelDownloadFile"), 1);
        window
            .shown("no download", |state| state.task.is_none())
            .await;
    })
    .await;
}

/// Unlike a download, an export has no limit: its folder is half written.
#[tokio::test]
async fn an_export_waits_for_the_connection_and_ends_whole() {
    // A download would end at its first look.
    let _patience = super::reads::Patience::of(Duration::ZERO);
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        window.telegram.hold_downloads(true);
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault { destination });
        window
            .shown("the export", |state| state.task == Some("export_vault"))
            .await;
        window.connection(NO_NETWORK, "WaitingForNetwork").await;
        tokio::time::sleep(READ_POLL * 4).await;
        window.ask(Command::Transfers).await.unwrap();
        assert!(window.replies(export).is_empty());
        window.connection(READY, "Ready").await;
        window.telegram.hold_downloads(false);
        let report = window.reply(export).await.unwrap();
        assert_eq!(
            (&report["complete"], &report["ok"]),
            (&json!(true), &json!(2))
        );
    })
    .await;
}

/// Lost and back while the channel is being verified again: by the time the
/// verification fails the connection is there, and yet nothing was refused.
#[tokio::test]
async fn a_connection_lost_again_while_verifying_does_not_end_an_export() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.telegram.hold_downloads(true);
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault { destination });
        window
            .shown("the export", |state| state.task == Some("export_vault"))
            .await;
        window.connection(CONNECTING, "Connecting").await;
        let flap = &[CONNECTING, READY];
        window.telegram.connection_at("getMessage", flap);
        window.telegram.connection(READY);
        window.telegram.hold_downloads(false);
        let report = window.reply(export).await.unwrap();
        assert_eq!(report["complete"], true);
    })
    .await;
}

/// A request without an answer is not waited for once the connection is gone.
#[tokio::test]
async fn a_connection_lost_while_verifying_does_not_hold_the_driver() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let download = window.held_download(node).await;
        window.connection(CONNECTING, "Connecting").await;
        window.telegram.mute(Some("getChatMember"));
        let asked = window.telegram.asked("getChatMember");
        window.telegram.connection(READY);
        window
            .until("the verification", |window| {
                window.telegram.asked("getChatMember") > asked
            })
            .await;
        window.telegram.connection(CONNECTING);
        let lost = Instant::now();
        window.ask(Command::Transfers).await.unwrap();
        // The request itself would last 30 seconds.
        assert!(lost.elapsed() < Duration::from_secs(15));
        window.telegram.mute(None);
        window.telegram.hold_downloads(false);
        window.telegram.connection(READY);
        window.reply(download).await.unwrap();
    })
    .await;
}

/// The connection goes while a file is being fetched: nothing is wrong with
/// that file, nor with the ones after it.
#[tokio::test]
async fn a_connection_lost_during_an_export_fails_no_file() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        window.telegram.connection_at("downloadFile", &[CONNECTING]);
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault { destination });
        window
            .shown("the loss", |state| state.connection == "Connecting")
            .await;
        window.ask(Command::Transfers).await.unwrap();
        assert!(window.replies(export).is_empty());
        window.connection(READY, "Ready").await;
        let report = window.reply(export).await.unwrap();
        assert_eq!(
            (&report["complete"], &report["ok"]),
            (&json!(true), &json!(2))
        );
        // Nor is it remembered as out of reach.
        let destination = window.folder("again");
        let report = window.ask(Command::ExportVault { destination }).await;
        assert_eq!(report.unwrap()["complete"], true);
    })
    .await;
}

#[tokio::test]
async fn offline_a_change_is_refused_and_local_reads_go_on() {
    session(async |window| {
        window.archive().await;
        window.connection(NO_NETWORK, "WaitingForNetwork").await;
        let (parent, name) = (None, "Folder".to_owned());
        let refusal = window.ask(Command::CreateFolder { parent, name }).await;
        assert_eq!(code(refusal), refused(CommandError::Offline));
        window.ask(Command::Transfers).await.unwrap();
        assert_eq!(window.state().pending_operations, Some(0));
    })
    .await;
}

#[tokio::test]
async fn opening_an_archive_again_ends_its_downloads() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let id = window.held_download(node).await;
        let open = window.send(Command::OpenVault);
        window.reply(open).await.unwrap();
        assert_eq!(
            code(window.reply(id).await),
            refused(CommandError::VaultChanged)
        );
        assert!(window.finished(id) < window.finished(open));
        window
            .shown("no download", |state| state.task.is_none())
            .await;
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_download_leaves_the_queue_and_the_rest_goes_on() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        window.telegram.hold_downloads(true);
        let folder = window.folder("saved");
        window
            .ask(Command::QueueDownloads {
                vault_id: vault,
                nodes: vec![node],
                destination: Some(folder.clone()),
            })
            .await
            .unwrap();
        let before = window.telegram.asked("downloadFile");
        window
            .until("the queue asking for it", |window| {
                window.telegram.asked("downloadFile") > before
            })
            .await;
        let transfers = window.ask(Command::Transfers).await.unwrap();
        let job = transfers["downloads"]["active"][0]["id"].clone();
        let job = serde_json::from_value(job).unwrap();
        window.ask(Command::CancelDownload { job }).await.unwrap();
        window
            .until("an empty queue", |window| {
                window.state().pending_downloads == Some(0)
            })
            .await;
        window.telegram.hold_downloads(false);
        window.upload(vault, "b.txt", b"after").await;
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_checkpoint_asked_twice_is_one_and_answers_both() {
    session(async |window| {
        window.archive().await;
        let before = window.telegram.asked("sendMessage");
        let first = window.held_checkpoint().await;
        let second = window.send(Command::CreateCheckpoint);
        // Commands are served between two looks at it.
        window.ask(Command::Transfers).await.unwrap();
        assert!(window.replies(first).is_empty() && window.replies(second).is_empty());
        window.telegram.hold_sends(false);
        let report = window.reply(first).await.unwrap();
        assert_eq!(report, window.reply(second).await.unwrap());
        assert_eq!(window.finished(first) + 1, window.finished(second));
        // As many documents as one alone.
        let both = window.telegram.asked("sendMessage");
        window.ask(Command::CreateCheckpoint).await.unwrap();
        let alone = window.telegram.asked("sendMessage") - both;
        assert_eq!(both - before, alone);
        window
            .shown("no checkpoint", |state| !state.checkpointing)
            .await;
    })
    .await;
}

#[tokio::test]
async fn a_checkpoint_asked_for_does_not_wait_for_the_network() {
    session(async |window| {
        window.archive().await;
        let id = window.held_checkpoint().await;
        window.telegram.connection(NO_NETWORK);
        assert_eq!(code(window.reply(id).await), refused(CommandError::Offline));
        window
            .shown("no checkpoint", |state| !state.checkpointing)
            .await;
        // And after it is back another can be made.
        window.telegram.hold_sends(false);
        window.connection(READY, "Ready").await;
        window.ask(Command::CreateCheckpoint).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn closing_gives_up_the_checkpoint_first_and_then_answers() {
    let (exit, window) = session(async |window| {
        window.archive().await;
        let checkpoint = window.held_checkpoint().await;
        let close = window.send(Command::Close);
        window.reply(close).await.unwrap();
        assert_eq!(
            code(window.reply(checkpoint).await),
            refused(CommandError::VaultChanged)
        );
        assert!(window.finished(checkpoint) < window.finished(close));
    })
    .await;
    assert_eq!(exit, Exit::Close);
    drop(window);
}

/// As it is today: whoever waits for a download, or comes after the end, gets
/// no answer from the driver. The window drops them with the session.
#[tokio::test]
async fn closing_leaves_downloads_and_later_commands_without_an_answer() {
    let (exit, window) = session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        window.held_download(node).await;
        window.send(Command::Close);
        window.send(Command::Transfers);
    })
    .await;
    assert_eq!(exit, Exit::Close);
    let close = window.sent.get() - 1;
    assert_eq!(window.replies(close).len(), 1);
    assert!(window.replies(close - 1).is_empty());
    assert!(window.replies(close + 1).is_empty());
}

#[tokio::test]
async fn a_logout_is_answered_and_ends_the_session() {
    let (exit, window) = session(async |window| {
        window.archive().await;
        window.ask(Command::Logout).await.unwrap();
    })
    .await;
    assert_eq!(exit, Exit::Logout);
    assert_eq!(window.telegram.asked("logOut"), 1);
}

#[tokio::test]
async fn a_session_ended_elsewhere_answers_the_checkpoint_asked_for() {
    let (exit, _) = session(async |window| {
        window.archive().await;
        let id = window.held_checkpoint().await;
        window.telegram.end_session();
        assert_eq!(
            code(window.reply(id).await),
            refused(CommandError::VaultChanged)
        );
        assert_eq!(window.state().state, "Closed");
    })
    .await;
    assert_eq!(exit, Exit::Closed);
}

#[tokio::test]
async fn a_session_ended_elsewhere_while_idle_is_closed_and_not_an_error() {
    let (exit, window) = session(async |window| {
        window.archive().await;
        window.telegram.end_session();
        window
            .shown("the end", |state| state.state == "Closed")
            .await;
    })
    .await;
    assert_eq!(exit, Exit::Closed);
    assert_eq!(window.telegram.asked("logOut"), 0);
}

/// The channel is read before what is already in the queue is sent.
#[tokio::test]
async fn an_archive_is_checked_before_its_queue_goes_on() {
    // On a slow machine the check may come before there is a queue.
    for _ in 0..5 {
        if checked_before_its_queue().await {
            return;
        }
    }
    panic!("the check always came before the queue was filled");
}

/// False when nothing was queued yet at the check.
async fn checked_before_its_queue() -> bool {
    let queued = Cell::new(false);
    session(async |window| {
        let open = window.send(Command::InitializeChannel { chat_id: CHAT });
        let mut last = open;
        for name in ["One", "Two", "Three"] {
            let (parent, name) = (None, name.to_owned());
            last = window.send(Command::CreateFolder { parent, name });
        }
        window
            .until("everything sent", |window| {
                window.background(STARTUP_CHECK) == 1
                    && window.telegram.asked("sendMessage") == 4
                    && window.state().pending_operations == Some(0)
            })
            .await;
        let sent = |said: &Said| match said {
            Said::Finished(id, sent, _) if *id == open => Some(*sent),
            Said::Background(STARTUP_CHECK, sent) => Some(*sent),
            _ => None,
        };
        let check = window.position("the check", |said| {
            matches!(said, Said::Background(STARTUP_CHECK, _))
        });
        queued.set(window.finished(last) < check);
        let log = window.log.said.borrow();
        // At the end of the command and at the check: the bootstrap alone.
        assert_eq!(log.iter().filter_map(sent).collect::<Vec<_>>(), [1, 1]);
    })
    .await;
    queued.get()
}

#[tokio::test]
async fn an_archive_check_leaves_the_way_to_downloads_and_ends_with_its_archive() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let id = window.held_download(node).await;
        let scope = serde_json::from_value(json!("full")).unwrap();
        window.ask(Command::StartCheck { scope }).await.unwrap();
        window
            .until("the check waiting", |window| {
                let paused = window.state().check.and_then(|check| check.paused);
                paused == Some(CheckPause::Transfers)
            })
            .await;
        window.telegram.hold_downloads(false);
        window.reply(id).await.unwrap();
        window
            .until("the end of the check", |window| {
                window.background(ARCHIVE_CHECK) == 1
            })
            .await;
        window
            .shown("no check", |state| state.check.is_none())
            .await;
        // One going on ends with the archive, and says nothing.
        window.telegram.hold_downloads(true);
        window.ask(Command::StartCheck { scope }).await.unwrap();
        window.ask(Command::OpenVault).await.unwrap();
        window
            .shown("no check", |state| state.check.is_none())
            .await;
        assert_eq!(window.background(ARCHIVE_CHECK), 1);
    })
    .await;
}
