//! The whole driver over a scripted Telegram: what is answered, how many
//! times and in what order (#123).
use super::telegram::{CHAT, Copies, FRIENDS, Telegram};
use super::*;
use crate::{
    mirror::{HydrationEvent, Hydrations, hydration_folder},
    previews::{LeftOutFiles, Picture, PictureMaker},
    sync::{BlockResult, Run},
    transfers::{
        disk::hold,
        reach::silent::{silence, silence_at_next_look},
    },
};
use gramvault_catalog::outbox::{DataPlan, Intention};
use gramvault_domain::{BlobId, LogicalName, OperationId, Revision, VersionId, commands::Action};
use gramvault_protocol::scalars::Timestamp;
use gramvault_telegram::saved::{Kinds, Wanted};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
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
    explorer: Hydrations,
    left_out: LeftOutFiles,
}

impl Log {
    fn say(&self, said: Said) {
        self.said.borrow_mut().push(said);
    }
}

impl DriverSink<u32> for Log {
    fn mirror(&self) -> Option<Hydrations> {
        Some(self.explorer.clone())
    }
    fn left_out_files(&self) -> Option<LeftOutFiles> {
        Some(self.left_out.clone())
    }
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
    /// Whether the small pictures of what is uploaded are made.
    draws: Arc<AtomicBool>,
    root: tempfile::TempDir,
}

/// The picture of any file, but of a damaged one.
fn draw(file: &Path) -> Option<Picture> {
    let damaged = std::fs::read(file).ok()?.starts_with(b"bad");
    (!damaged).then(|| Picture {
        jpeg: vec![0xff, 0xd8, 0xff, 0xe0],
        width: 226,
        height: 320,
    })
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

    /// What a "Sync now" of `source` into the top of the archive does.
    fn sync(&self, vault: VaultId, source: &Path) -> Run {
        let paths = gramvault_platform::paths::AppPaths::for_vault(
            &self.data(),
            super::telegram::ACCOUNT,
            vault.as_uuid(),
        )
        .unwrap();
        let reader = gramvault_catalog::CatalogReader::open(&paths.catalog.join("catalog.sqlite3"));
        let view = reader.unwrap().sync_view(vault).unwrap();
        let (plan, _) = crate::sync::build(
            source,
            view.root,
            &view,
            &Default::default(),
            &Default::default(),
            &[],
            &Default::default(),
            &Default::default(),
            &mut |_| (),
        )
        .unwrap();
        Run::new(&plan)
    }

    /// Sends the next block of `run`; None once it is over.
    async fn sync_step(&self, vault: VaultId, run: &mut Run) -> Option<BlockResult> {
        let block = run.next_block()?;
        let vault_id = vault.as_uuid();
        let answer = self.ask(Command::SyncStep { vault_id, block }).await;
        let result = serde_json::from_value(answer.unwrap()).unwrap();
        run.record(&result);
        Some(result)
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
    session_on(Telegram::new(), tempfile::tempdir().unwrap(), story).await
}

/// Each story has a data folder of its own.
const PROFILE: Uuid = Uuid::from_u128(1);

/// Starts the app again on the same PC and account.
async fn reopened(window: Window, story: impl AsyncFnOnce(&Window)) -> (Exit, Window) {
    session_on(window.telegram.again(), window.root, story).await
}

async fn session_on(
    telegram: Telegram,
    root: tempfile::TempDir,
    story: impl AsyncFnOnce(&Window),
) -> (Exit, Window) {
    let (sender, mut commands) = mpsc::channel(64);
    let window = Window {
        telegram: telegram.clone(),
        commands: RefCell::new(Some(sender)),
        sent: Cell::new(0),
        labels: RefCell::default(),
        draws: Arc::default(),
        log: Log {
            said: Rc::default(),
            explorer: Hydrations::default(),
            left_out: LeftOutFiles::default(),
            telegram: telegram.clone(),
        },
        root,
    };
    let data = window.data();
    std::fs::create_dir_all(&data).unwrap();
    let mut live = telegram.sign_in(&data, PROFILE).await;
    live.set_picture_maker(PictureMaker::new(Arc::new(draw), window.draws.clone()));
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
        Exit::SignInAgain => drop(live.forget_sign_in().await.unwrap()),
        Exit::Closed => drop(live.ended(LIMIT).await.unwrap()),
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

/// An archive visited for one reading, as the command line does, opens without
/// being the saved one, and does not become it (#128).
#[tokio::test]
async fn a_visited_archive_is_read_and_not_saved() {
    let node = Cell::new(None);
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        node.set(Some((vault, window.upload(vault, "a.txt", b"hello").await)));
    })
    .await;
    let (vault, node) = node.get().unwrap();
    let data = window.data();
    let profile = data
        .join("sessions")
        .join(PROFILE.to_string())
        .join("profile.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&profile).unwrap()).unwrap();
    let chat = saved["selection"]["chat_id"].as_i64().unwrap();
    saved["selection"] = Value::Null;
    std::fs::write(&profile, serde_json::to_vec(&saved).unwrap()).unwrap();

    let mut live = window.telegram.again().sign_in(&data, PROFILE).await;
    // As the command line does before it chooses an archive.
    live.advance().await.unwrap();
    live.drain_updates().unwrap();
    assert!(
        LiveVault::open(&mut live, &data).await.is_err(),
        "nothing is selected"
    );
    live.visit_channel(chat, vault.as_uuid()).await.unwrap();
    let archive = LiveVault::open(&mut live, &data).await.unwrap();
    let destination = window.folder("visited");
    archive
        .download_file(&mut live, node, &destination)
        .await
        .unwrap();
    assert_eq!(std::fs::read(destination.join("a.txt")).unwrap(), b"hello");
    assert_eq!(live.saved_selection(), None);
    archive.close(&mut live).await.unwrap();
    live.close().await.unwrap();
}

impl Window {
    /// As a realignment that left `action` out would.
    fn leave_out(&self, vault: VaultId, action: Action, source: Option<PathBuf>) -> OperationId {
        let operation_id = OperationId::new_random();
        let intention = Intention::new(
            gramvault_domain::commands::Command {
                operation_id,
                vault_id: vault,
                action,
            },
            source.map_or(DataPlan::None, |source| DataPlan::Upload { source }),
        );
        let paths = gramvault_platform::paths::AppPaths::for_vault(
            &self.data(),
            super::telegram::ACCOUNT,
            vault.as_uuid(),
        )
        .unwrap();
        let catalog = rusqlite::Connection::open(paths.catalog.join("catalog.sqlite3")).unwrap();
        catalog.busy_timeout(Duration::from_secs(10)).unwrap();
        let now = Timestamp::from_system_time(std::time::SystemTime::now()).unwrap();
        let id = operation_id.as_uuid();
        let row = rusqlite::params![
            vault.as_bytes(),
            id.as_bytes(),
            serde_json::to_string(&intention).unwrap(),
            now.as_str()
        ];
        let insert = "INSERT INTO left_out(vault_id,operation_id,kind,payload_json,sent,left_at) VALUES(?1,?2,'test',?3,0,?4)";
        catalog.execute(insert, row).unwrap();
        operation_id
    }
}

#[tokio::test]
async fn changes_left_out_say_where_their_pictures_come_from() {
    session(async |window| {
        let vault = window.archive().await;
        let sea = window.upload(vault, "sea.jpg", b"sea").await;
        let note = window.upload(vault, "note.txt", b"note").await;
        let folder = Command::CreateFolder {
            parent: None,
            name: "Trip".into(),
        };
        window.ask(folder).await.unwrap();
        window
            .until("the folder", |window| window.node(vault, "Trip").is_some())
            .await;
        let root = window.node(vault, "Trip").unwrap();
        let expected_revision = Revision::ONE;
        let trash = |node_id| Action::Trash {
            node_id,
            expected_revision,
        };
        let create = |name: &str| Action::CreateFile {
            node_id: NodeId::new_random(),
            parent_id: root,
            name: LogicalName::new(name).unwrap(),
            version_id: VersionId::new_random(),
            blob_id: BlobId::new_random(),
        };
        let here = window.root.path().join("sun.jpg");
        std::fs::write(&here, b"sun").unwrap();
        let text = window.root.path().join("note.txt");
        let gone = window.root.path().join("gone.jpg");
        let left = [
            window.leave_out(vault, trash(sea), None),
            window.leave_out(vault, trash(note), None),
            window.leave_out(vault, trash(root), None),
            window.leave_out(vault, create("sun.jpg"), Some(here.clone())),
            window.leave_out(vault, create("text.txt"), Some(text)),
            window.leave_out(vault, create("gone.jpg"), Some(gone)),
        ];

        let list = window.ask(Command::LeftOut).await.unwrap();
        let of = |at: usize| {
            let entries = list["entries"].as_array().unwrap();
            let id = json!(left[at].as_uuid());
            entries
                .iter()
                .find(|entry| entry["operation"] == id)
                .unwrap()
        };
        assert_eq!(of(0)["picture"]["node"], json!(sea));
        assert!(of(0)["picture"]["version"].is_string());
        assert!(of(1)["picture"].is_null(), "a text has none");
        assert!(of(2)["picture"].is_null() && of(2)["directory"] == true);
        assert_eq!(of(0)["directory"], false);
        let local: Vec<_> = (0..6).map(|at| of(at)["local"] == true).collect();
        assert_eq!(local, [false, false, false, true, false, false]);
        // The window learns which change has one, never where the file is.
        let folder = window.root.path().file_name().unwrap().to_str().unwrap();
        assert!(!list.to_string().contains(folder));
        let files = &window.log.left_out;
        assert_eq!(files.get(left[3]), Some(here));
        assert_eq!(files.get(left[4]), None);
        assert_eq!(files.get(left[5]), None);
    })
    .await;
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

/// A confirmation that is late, as behind large files, does not hold what the
/// user asks for; what was sent is confirmed later and never sent twice.
#[tokio::test]
async fn a_late_confirmation_does_not_hold_the_commands() {
    let (_, window) = session(async |window| {
        window.archive().await;
        window.telegram.hold_sends(true);
        let before = window.telegram.asked("sendMessage");
        let (parent, name) = (None, "First".to_owned());
        window
            .ask(Command::CreateFolder { parent, name })
            .await
            .unwrap();
        window
            .until("the event sent", |window| {
                window.telegram.asked("sendMessage") > before
            })
            .await;
        let asked = Instant::now();
        let (parent, name) = (None, "Second".to_owned());
        window
            .ask(Command::CreateFolder { parent, name })
            .await
            .unwrap();
        // The wait alone would last ten seconds.
        assert!(asked.elapsed() < Duration::from_secs(5));
        window.telegram.hold_sends(false);
        window
            .shown("both confirmed", |state| {
                state.pending_operations == Some(0)
            })
            .await;
        assert_eq!(window.telegram.asked("sendMessage"), before + 2);
    })
    .await;
    drop(window);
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

/// What the window gets of the code, as it gets it.
fn code_shown(state: &Snapshot) -> Value {
    serde_json::to_value(state).unwrap()["qr"].clone()
}

#[tokio::test]
async fn a_code_is_shown_renewed_and_scanned() {
    let root = tempfile::tempdir().unwrap();
    let (exit, _) = session_on(Telegram::signed_out(), root, async |window| {
        window
            .shown("the number", |state| state.state == "Phone")
            .await;
        let generation = window.state().generation;
        assert_eq!(code_shown(&window.state()), Value::Null);
        window.ask(Command::SignInQr { generation }).await.unwrap();
        window
            .shown("a code", |state| {
                code_shown(state) == "tg://login?token=made-up-1"
            })
            .await;
        // Seen in the window, never printed.
        assert!(!format!("{:?}", window.state()).contains("made-up"));
        window.telegram.renew_code();
        window
            .shown("another", |state| {
                code_shown(state) == "tg://login?token=made-up-2"
            })
            .await;
        window.telegram.scan(false);
        window
            .shown("the account", |state| {
                state.state == "Ready" && state.account_verified
            })
            .await;
        assert_eq!(code_shown(&window.state()), Value::Null);
    })
    .await;
    assert_eq!(exit, Exit::Close);
}

#[tokio::test]
async fn after_the_code_the_password_may_be_asked_for() {
    let root = tempfile::tempdir().unwrap();
    session_on(Telegram::signed_out(), root, async |window| {
        window
            .shown("the number", |state| state.state == "Phone")
            .await;
        let generation = window.state().generation;
        window.ask(Command::SignInQr { generation }).await.unwrap();
        window.telegram.scan(true);
        window
            .shown("the password", |state| state.state == "Password")
            .await;
        // Too late to go back to the number: the phone has confirmed.
        let generation = window.state().generation;
        let back = window.ask(Command::SignInPhone { generation }).await;
        assert_eq!(code(back), refused(CommandError::NotAsked));
        assert_eq!(window.telegram.asked("logOut"), 0);
    })
    .await;
}

#[tokio::test]
async fn a_number_after_a_code_goes_in_a_session_begun_again() {
    let root = tempfile::tempdir().unwrap();
    let (exit, window) = session_on(Telegram::signed_out(), root, async |window| {
        window
            .shown("the number", |state| state.state == "Phone")
            .await;
        let generation = window.state().generation;
        // Nothing to give up yet.
        let back = window.ask(Command::SignInPhone { generation }).await;
        assert_eq!(code(back), refused(CommandError::NotAsked));
        window.ask(Command::SignInQr { generation }).await.unwrap();
        window
            .shown("a code", |state| state.state == "OtherDeviceConfirmation")
            .await;
        // A click on what was there before the code.
        let back = window.ask(Command::SignInPhone { generation }).await;
        assert_eq!(code(back), refused(CommandError::StaleChallenge));
        let generation = window.state().generation;
        window
            .ask(Command::SignInPhone { generation })
            .await
            .unwrap();
    })
    .await;
    assert_eq!(exit, Exit::SignInAgain);
    assert_eq!(window.telegram.asked("logOut"), 1);
    // The same profile, with its folder free again.
    reopened(window, async |window| {
        window
            .shown("the number again", |state| state.state == "Phone")
            .await;
        let generation = window.state().generation;
        let value = "+390000000000".into();
        window
            .ask(Command::Answer { generation, value })
            .await
            .unwrap();
        window
            .shown("the password", |state| state.state == "Password")
            .await;
    })
    .await;
}

#[tokio::test]
async fn without_a_connection_the_code_is_neither_asked_for_nor_given_up() {
    let root = tempfile::tempdir().unwrap();
    session_on(Telegram::signed_out(), root, async |window| {
        window
            .shown("the number", |state| state.state == "Phone")
            .await;
        let generation = window.state().generation;
        window.connection(NO_NETWORK, "WaitingForNetwork").await;
        let asked = window.ask(Command::SignInQr { generation }).await;
        assert_eq!(code(asked), refused(CommandError::Offline));
        assert_eq!(window.telegram.asked("requestQrCodeAuthentication"), 0);
        let back = window.ask(Command::SignInPhone { generation }).await;
        assert_eq!(code(back), refused(CommandError::Offline));
    })
    .await;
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

/// How many files are in a folder, hidden ones too.
fn files(folder: &Path) -> usize {
    std::fs::read_dir(folder).map_or(0, |files| files.count())
}

impl Window {
    /// Waits until the disk holds a work, and
    /// checks that the other commands are answered meanwhile.
    async fn slow_disk(&self) {
        self.until("a work on the disk", |_| hold::waiting() == 1)
            .await;
        for _ in 0..3 {
            let asked = Instant::now();
            self.ask(Command::Transfers).await.unwrap();
            assert!(asked.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(READ_POLL / 2).await;
        }
        assert_eq!(hold::waiting(), 1);
    }

    async fn queue(&self, vault_id: VaultId, node: NodeId, folder: &Path) {
        let (nodes, destination) = (vec![node], Some(folder.to_owned()));
        self.ask(Command::QueueDownloads {
            vault_id,
            nodes,
            destination,
        })
        .await
        .unwrap();
    }

    async fn queue_ended(&self) {
        self.shown("an empty queue", |state| state.pending_downloads == Some(0))
            .await;
    }
}

/// A large file is added to its destination, then read again: neither holds
/// the other commands, and nothing has its name before the end (#137).
#[tokio::test]
async fn a_download_on_a_slow_disk_does_not_hold_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        for (index, works) in [0, 1].into_iter().enumerate() {
            let folder = window.folder(&format!("saved-{index}"));
            hold::after(works);
            let destination = Some(folder.clone());
            let download = window.send(Command::DownloadFile { node, destination });
            window.slow_disk().await;
            assert!(!folder.join("a.txt").exists());
            assert!(window.replies(download).is_empty());
            hold::set(false);
            window.reply(download).await.unwrap();
            assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"hello");
            assert_eq!(files(&folder), 1);

            let folder = window.folder(&format!("queued-{index}"));
            hold::after(works);
            window.queue(vault, node, &folder).await;
            window.slow_disk().await;
            assert!(!folder.join("a.txt").exists());
            hold::set(false);
            window.queue_ended().await;
            assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"hello");
            assert_eq!(files(&folder), 1);
        }
    })
    .await;
}

#[tokio::test]
async fn an_export_on_a_slow_disk_does_not_hold_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        // Two works for each file, and the final check of them all.
        for works in 0..5 {
            hold::after(works);
            let destination = window.folder(&format!("exported-{works}"));
            let export = window.send(Command::ExportVault { destination });
            window.slow_disk().await;
            assert!(window.replies(export).is_empty());
            hold::set(false);
            let report = window.reply(export).await.unwrap();
            assert_eq!(
                (&report["complete"], &report["ok"], &report["files"]),
                (&json!(true), &json!(2), &json!(2)),
                "{works}"
            );
        }
    })
    .await;
}

/// What the final check of an export finds is still told.
#[tokio::test]
async fn a_file_changed_before_the_final_check_is_reported() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        hold::after(2);
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault {
            destination: destination.clone(),
        });
        window.slow_disk().await;
        let root = std::fs::read_dir(destination).unwrap().next().unwrap();
        std::fs::write(root.unwrap().path().join("a.txt"), b"HELLO").unwrap();
        hold::set(false);
        let report = window.reply(export).await.unwrap();
        assert_eq!(
            (&report["complete"], &report["mismatched"]),
            (&json!(false), &json!(1))
        );
    })
    .await;
}

#[tokio::test]
async fn a_download_cancelled_while_it_is_written_leaves_nothing() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        for works in [0, 1] {
            let folder = window.folder("saved");
            hold::after(works);
            window.queue(vault, node, &folder).await;
            window.slow_disk().await;
            let transfers = window.ask(Command::Transfers).await.unwrap();
            let job = transfers["downloads"]["active"][0]["id"].clone();
            let job = serde_json::from_value(job).unwrap();
            let deleted = window.telegram.asked("deleteFile");
            window.ask(Command::CancelDownload { job }).await.unwrap();
            window.queue_ended().await;
            window.until("nothing left", |_| files(&folder) == 0).await;
            // The copy Telegram has too.
            assert_eq!(window.telegram.asked("deleteFile"), deleted + 1);
            hold::set(false);
        }
    })
    .await;
}

/// The queue starts again from what Telegram has here, without fetching it.
#[tokio::test]
async fn closing_the_archive_while_a_file_is_written_leaves_nothing() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        for works in [0, 1] {
            let (one, queued) = (window.folder("one"), window.folder("queued"));
            hold::after(works);
            let destination = Some(one.clone());
            let download = window.send(Command::DownloadFile { node, destination });
            window.slow_disk().await;
            window.ask(Command::OpenVault).await.unwrap();
            assert_eq!(
                code(window.reply(download).await),
                refused(CommandError::VaultChanged)
            );
            assert_eq!(files(&one), 0);

            let deleted = window.telegram.asked("deleteFile");
            hold::after(works);
            window.queue(vault, node, &queued).await;
            window.slow_disk().await;
            window.ask(Command::OpenVault).await.unwrap();
            assert_eq!(files(&queued), 0);
            assert_eq!(window.telegram.asked("deleteFile"), deleted);
            hold::set(false);
            window.queue_ended().await;
            assert_eq!(std::fs::read(queued.join("a.txt")).unwrap(), b"hello");
            assert_eq!(files(&queued), 1);
            std::fs::remove_file(queued.join("a.txt")).unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn a_connection_lost_while_a_file_is_written_harms_nothing() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        for works in [0, 1] {
            let folder = window.folder(&format!("saved-{works}"));
            hold::after(works);
            let destination = Some(folder.clone());
            let download = window.send(Command::DownloadFile { node, destination });
            window.slow_disk().await;
            window.connection(CONNECTING, "Connecting").await;
            hold::set(false);
            tokio::time::sleep(READ_POLL * 3).await;
            assert!(!folder.join("a.txt").exists());
            window.connection(READY, "Ready").await;
            window.reply(download).await.unwrap();
            assert_eq!(files(&folder), 1);
            // Given up, it leaves nothing.
            let _patience = super::reads::Patience::of(READ_POLL);
            let folder = window.folder(&format!("lost-{works}"));
            hold::after(works);
            let destination = Some(folder.clone());
            let download = window.send(Command::DownloadFile { node, destination });
            window.slow_disk().await;
            window.connection(CONNECTING, "Connecting").await;
            assert_eq!(
                code(window.reply(download).await),
                refused(CommandError::Offline)
            );
            window.until("nothing left", |_| files(&folder) == 0).await;
            hold::set(false);
            window.connection(READY, "Ready").await;
        }
    })
    .await;
}

/// In parts, each is a work of its own, and what is done stays done.
#[tokio::test]
async fn a_file_in_parts_goes_on_from_the_part_it_was_at() {
    crate::vault::PARTS.set(Some((8, 4)));
    session(async |window| {
        let vault = window.archive().await;
        let bytes = b"one two three";
        let node = window.upload(vault, "a.txt", bytes).await;
        let parts = 4;
        // The parts, and the reading of the whole.
        for works in 0..=parts {
            let one = window.folder(&format!("one-{works}"));
            hold::after(works);
            let destination = Some(one.clone());
            let download = window.send(Command::DownloadFile { node, destination });
            window.slow_disk().await;
            assert!(!one.join("a.txt").exists());
            hold::set(false);
            window.reply(download).await.unwrap();
            assert_eq!(std::fs::read(one.join("a.txt")).unwrap(), bytes);
            assert_eq!(files(&one), 1);

            let queued = window.folder(&format!("queued-{works}"));
            hold::after(works);
            window.queue(vault, node, &queued).await;
            window.slow_disk().await;
            let asked = window.telegram.asked("downloadFile");
            window.ask(Command::OpenVault).await.unwrap();
            hold::set(false);
            window.queue_ended().await;
            assert_eq!(std::fs::read(queued.join("a.txt")).unwrap(), bytes);
            assert_eq!(files(&queued), 1);
            // The parts not yet there, and the first event that opening reads.
            let again = window.telegram.asked("downloadFile") - asked;
            assert_eq!(again, parts - works + 1, "{works}");
        }
    })
    .await;
    crate::vault::PARTS.set(None);
}

/// As with a USB drive: the write fails, and it is done again.
#[tokio::test]
async fn a_folder_away_while_a_file_is_written_is_waited_for() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        for works in [0, 1] {
            let (here, away) = (window.folder("drive"), window.root.path().join("away"));
            hold::after(works);
            window.queue(vault, node, &here).await;
            window.slow_disk().await;
            std::fs::rename(&here, &away).unwrap();
            hold::set(false);
            tokio::time::sleep(READ_POLL * 4).await;
            assert_eq!(window.state().pending_downloads, Some(1));
            std::fs::rename(&away, &here).unwrap();
            window.queue_ended().await;
            assert_eq!(std::fs::read(here.join("a.txt")).unwrap(), b"hello");
            std::fs::remove_file(here.join("a.txt")).unwrap();
            // Back before anybody saw it was away.
            hold::after(works);
            window.queue(vault, node, &here).await;
            window.slow_disk().await;
            window.connection(CONNECTING, "Connecting").await;
            std::fs::rename(&here, &away).unwrap();
            hold::set(false);
            tokio::time::sleep(READ_POLL).await;
            std::fs::rename(&away, &here).unwrap();
            window.connection(READY, "Ready").await;
            window.queue_ended().await;
            assert_eq!(std::fs::read(here.join("a.txt")).unwrap(), b"hello");
            assert_eq!(files(&here), 1);
            std::fs::remove_file(here.join("a.txt")).unwrap();
        }
    })
    .await;
}

/// The same bytes appear under the name wanted: the job ends with those.
#[tokio::test]
async fn a_queued_download_that_ends_early_leaves_nothing() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let folder = window.folder("saved");
        hold::set(true);
        window.queue(vault, node, &folder).await;
        window.slow_disk().await;
        let deleted = window.telegram.asked("deleteFile");
        std::fs::write(folder.join("a.txt"), b"hello").unwrap();
        window.queue_ended().await;
        window
            .until("only the file", |window| {
                hold::waiting() == 0
                    && files(&folder) == 1
                    && window.telegram.asked("deleteFile") == deleted + 1
            })
            .await;
        hold::set(false);
    })
    .await;
}

#[tokio::test]
async fn file_explorer_on_a_slow_disk_does_not_hold_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let fetched = hydration_folder(&window.data(), super::telegram::ACCOUNT);
        hold::set(true);
        let events = window.log.explorer.request(vault, node, None);
        window.slow_disk().await;
        hold::set(false);
        let mut ready = None;
        window
            .until("the content", |_| {
                ready = events.try_iter().find_map(|event| match event {
                    HydrationEvent::Ready(path) => Some(path),
                    HydrationEvent::Progress { .. } => None,
                    HydrationEvent::Failed(error) => panic!("{error}"),
                });
                ready.is_some()
            })
            .await;
        let ready = ready.unwrap();
        assert_eq!(std::fs::read(&ready).unwrap(), b"hello");
        std::fs::remove_file(ready).unwrap();
        // Whoever asked goes away meanwhile.
        hold::set(true);
        let events = window.log.explorer.request(vault, node, None);
        window.slow_disk().await;
        drop(events);
        window.until("nothing left", |_| files(&fetched) == 0).await;
        hold::set(false);
    })
    .await;
}

/// Damaged bytes are refused once, and are neither written nor asked again.
#[tokio::test]
async fn damaged_bytes_on_a_slow_disk_end_the_download() {
    crate::vault::PARTS.set(Some((8, 4)));
    session(async |window| {
        let vault = window.archive().await;
        let whole = window.upload(vault, "a.txt", b"hello").await;
        let parts = window.upload(vault, "b.txt", b"one two three").await;
        window.telegram.spoil();
        for node in [whole, parts] {
            let folder = window.folder("saved");
            let asked = window.telegram.asked("downloadFile");
            hold::set(true);
            let destination = Some(folder.clone());
            let download = window.send(Command::DownloadFile { node, destination });
            window.slow_disk().await;
            hold::set(false);
            window.reply(download).await.unwrap_err();
            assert_eq!(window.telegram.asked("downloadFile"), asked + 1);
            window.until("nothing left", |_| files(&folder) == 0).await;

            window.queue(vault, node, &folder).await;
            window.queue_ended().await;
            window.until("nothing left", |_| files(&folder) == 0).await;
        }
    })
    .await;
    crate::vault::PARTS.set(None);
}

/// A file that appears under the name of one being exported is left alone,
/// and nothing stays of the export of that one.
#[tokio::test]
async fn a_name_taken_while_a_file_is_exported_leaves_nothing_else() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        hold::after(1);
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault {
            destination: destination.clone(),
        });
        window.slow_disk().await;
        let root = std::fs::read_dir(destination).unwrap().next().unwrap();
        let root = root.unwrap().path();
        assert_eq!(files(&root), 2, "the manifest and the one being written");
        std::fs::write(root.join("a.txt"), b"mine").unwrap();
        window
            .until("nothing else left", |_| files(&root) == 2)
            .await;
        hold::set(false);
        let report = window.reply(export).await.unwrap();
        assert_eq!(report["complete"], json!(false));
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"mine");
        assert_eq!(files(&root), 2);
    })
    .await;
}

const EXPORT: &str = "export_vault";

impl Window {
    /// The exports going on.
    async fn exports(&self) -> Vec<Value> {
        let listing = self.ask(Command::Exports).await.unwrap();
        listing["exports"].as_array().unwrap().clone()
    }

    /// Waits until the only export is in this state, and gives it.
    async fn export_in(&self, state: &str) -> Value {
        let deadline = Instant::now() + LIMIT;
        loop {
            let exports = self.exports().await;
            if exports.len() == 1 && exports[0]["state"] == state {
                return exports[0].clone();
            }
            assert!(Instant::now() < deadline, "never {state}: {exports:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Starts an export that Telegram keeps waiting; gives its folder too.
    async fn held_export(&self) -> (u32, PathBuf) {
        self.telegram.hold_downloads(true);
        let destination = self.folder("exported");
        let id = self.send(Command::ExportVault { destination });
        let export = self.export_in("running").await;
        (id, PathBuf::from(export["folder"].as_str().unwrap()))
    }

    async fn resumed_export_ends(&self) {
        self.until("the end of the export", |window| {
            window.background(EXPORT) == 1
        })
        .await;
        assert!(self.exports().await.is_empty());
    }

    async fn start(&self, vault: VaultId) {
        self.ask(Command::Start { chat_id: None }).await.unwrap();
        assert_eq!(
            self.state().selection.unwrap().vault_id,
            vault.as_uuid(),
            "the archive of before"
        );
        self.read_saved(true).await;
    }
}

/// The notes of the exports going on, wherever they are under `data`.
fn export_notes(data: &Path) -> usize {
    notes(data, "exports.json")
}

fn notes(data: &Path, name: &str) -> usize {
    let entries = std::fs::read_dir(data).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.file_type().unwrap().is_dir() {
            true => notes(&entry.path(), name),
            false => usize::from(entry.file_name() == name),
        })
        .sum()
}

fn manifest(root: &Path) -> crate::folders::Manifest {
    let bytes = std::fs::read(root.join(crate::folders::MANIFEST)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Whoever exports nothing has nothing that starts, now or later.
#[tokio::test]
async fn without_exports_nothing_goes_on_by_itself() {
    let mut vault = None;
    let (_, window) = session(async |window| {
        let id = window.archive().await;
        window.upload(id, "a.txt", b"hello").await;
        assert!(window.exports().await.is_empty());
        vault = Some(id);
    })
    .await;
    let (_, window) = reopened(window, async |window| {
        window.start(vault.unwrap()).await;
        window
            .until("the check at opening", |window| {
                window.background(STARTUP_CHECK) == 1
            })
            .await;
        tokio::time::sleep(READ_POLL * 2).await;
        assert!(window.exports().await.is_empty());
        assert_eq!(window.state().task, None);
        assert_eq!(window.background(EXPORT), 0);
    })
    .await;
    assert_eq!(export_notes(&window.data()), 0);
}

#[tokio::test]
async fn an_export_goes_on_when_the_app_starts_again() {
    let mut going = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        let (_, root) = window.held_export().await;
        going = Some((vault, root));
    })
    .await;
    let (vault, root) = going.unwrap();
    assert_eq!(export_notes(&window.data()), 1);
    assert_eq!(manifest(&root).summary.pending, 2);
    let (_, window) = reopened(window, async |window| {
        window.start(vault).await;
        let export = window.export_in("running").await;
        assert_eq!((&export["done"], &export["total"]), (&json!(0), &json!(2)));
        // Not before what is uncertain in the channel is known.
        assert_eq!(window.background(STARTUP_CHECK), 1);
        window.telegram.hold_downloads(false);
        window.resumed_export_ends().await;
    })
    .await;
    assert!(manifest(&root).complete);
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"hello");
    assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"world");
    assert_eq!(files(&root), 3);
    assert_eq!(export_notes(&window.data()), 0);
}

/// The power went before the manifest was saved: what is on the disk is
/// checked, not fetched again, and a file that is not ours is not touched.
#[tokio::test]
async fn files_written_but_not_recorded_are_checked_and_kept() {
    let mut going = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        for (name, bytes) in [
            ("a.txt", b"hello"),
            ("b.txt", b"world"),
            ("c.txt", b"other"),
        ] {
            window.upload(vault, name, bytes).await;
        }
        let (_, root) = window.held_export().await;
        going = Some((vault, root));
    })
    .await;
    let (vault, root) = going.unwrap();
    std::fs::write(root.join("a.txt"), b"hello").unwrap();
    std::fs::write(root.join("b.txt"), b"WORLD").unwrap();
    std::fs::write(root.join(".gramvault-manifest-xyz123"), b"{").unwrap();
    // The window keeps the folder until the end.
    let (_, _window) = reopened(window, async |window| {
        window.telegram.hold_downloads(false);
        hold::set(true);
        window.start(vault).await;
        window.slow_disk().await;
        hold::set(false);
        window.resumed_export_ends().await;
    })
    .await;
    let manifest = manifest(&root);
    let summary = manifest.summary;
    assert!(!manifest.complete);
    // Fetched again, a.txt would not have taken the place of the one there.
    assert_eq!((summary.ok, summary.failed, summary.pending), (2, 1, 0));
    assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"WORLD");
    let names = std::fs::read_dir(&root).unwrap();
    let names: Vec<_> = names.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names.len(), 4, "{names:?}");
}

#[tokio::test]
async fn an_export_goes_on_when_its_archive_is_opened_again() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        let (export, root) = window.held_export().await;
        window.ask(Command::OpenVault).await.unwrap();
        let ended = window.reply(export).await.unwrap();
        assert_eq!(ended["interrupted"], true);
        window.telegram.hold_downloads(false);
        window.resumed_export_ends().await;
        assert!(manifest(&root).complete);
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_export_keeps_its_files_and_does_not_come_back() {
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        // The second file is being written.
        hold::after(2);
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault { destination });
        window.slow_disk().await;
        let going = window.export_in("running").await;
        assert_eq!((&going["done"], &going["total"]), (&json!(1), &json!(2)));
        let root = PathBuf::from(going["folder"].as_str().unwrap());
        let id = serde_json::from_value(going["id"].clone()).unwrap();
        let cancel = Command::CancelExport { export: id };
        assert_eq!(window.ask(cancel).await.unwrap()["cancelled"], true);
        assert_eq!(window.reply(export).await.unwrap()["cancelled"], true);
        hold::set(false);
        window
            .until("only what was written", |_| files(&root) == 2)
            .await;
        let summary = manifest(&root).summary;
        assert_eq!((summary.ok, summary.cancelled), (1, 1));
        // Asked twice, there is nothing left to cancel.
        let cancel = Command::CancelExport { export: id };
        assert_eq!(window.ask(cancel).await.unwrap()["cancelled"], false);
        window.ask(Command::OpenVault).await.unwrap();
        assert!(window.exports().await.is_empty());
    })
    .await;
    assert_eq!(export_notes(&window.data()), 0);
}

/// A drive taken away while the export goes on: nothing failed, the other
/// work does not wait for it, and it goes on once the drive is back.
#[tokio::test]
async fn an_export_waits_for_its_folder() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        let (export, root) = window.held_export().await;
        let away = window.root.path().join("away");
        std::fs::rename(&root, &away).unwrap();
        window.telegram.hold_downloads(false);
        window.export_in("away").await;
        window.shown("no task", |state| state.task.is_none()).await;
        window.upload(vault, "c.txt", b"other").await;
        // Another folder with its name is not it.
        std::fs::create_dir(&root).unwrap();
        let mut other = manifest(&away);
        other.head_seq += 1;
        let bytes = serde_json::to_vec(&other).unwrap();
        std::fs::write(root.join(crate::folders::MANIFEST), bytes).unwrap();
        tokio::time::sleep(READ_POLL * 4).await;
        window.export_in("away").await;
        assert_eq!(files(&root), 1);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::rename(&away, &root).unwrap();
        let report = window.reply(export).await.unwrap();
        assert_eq!(
            (&report["complete"], &report["ok"]),
            (&json!(true), &json!(2))
        );
    })
    .await;
}

/// The archive as it was when the export began, but for what is gone.
#[tokio::test]
async fn a_file_deleted_for_good_meanwhile_is_reported_missing() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        let gone = window.upload(vault, "b.txt", b"world").await;
        let (export, root) = window.held_export().await;
        let trash = Command::Trash {
            node: Some(gone),
            nodes: Vec::new(),
        };
        window.ask(trash).await.unwrap();
        window
            .shown("it in the trash", |state| {
                state.pending_operations == Some(0)
            })
            .await;
        window
            .ask(Command::Purge {
                nodes: Some(vec![gone]),
                delete_remote: true,
            })
            .await
            .unwrap();
        // The channel is left alone while the export reads it.
        let away = window.root.path().join("away");
        std::fs::rename(&root, &away).unwrap();
        window.telegram.hold_downloads(false);
        window
            .until("its copy deleted", |window| {
                window.telegram.asked("deleteMessages") > 0
            })
            .await;
        std::fs::rename(&away, &root).unwrap();
        let report = window.reply(export).await.unwrap();
        assert_eq!((&report["ok"], &report["failed"]), (&json!(1), &json!(1)));
        let missing = |entry: &crate::folders::ManifestEntry| {
            entry.path == "b.txt" && entry.outcome == crate::folders::Outcome::Missing
        };
        assert!(manifest(&root).entries.iter().any(missing));
    })
    .await;
}

/// Telegram does not give the last file for a while: it is asked for again,
/// and the export is not over without it.
#[tokio::test]
async fn an_export_asks_again_for_a_file_telegram_did_not_give() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        window.telegram.fail(Some("downloadFile"));
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault { destination });
        window.export_in("waiting").await;
        tokio::time::sleep(READ_POLL * 4).await;
        assert!(window.replies(export).is_empty());
        window.telegram.fail(None);
        let report = window.reply(export).await.unwrap();
        assert_eq!(report["complete"], true);
    })
    .await;
}

/// The queue does not wait for the end of an export, which can take days.
#[tokio::test]
async fn an_export_and_the_queue_go_on_in_turn() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        window.upload(vault, "b.txt", b"world").await;
        window.upload(vault, "c.txt", b"other").await;
        let (export, _) = window.held_export().await;
        window.queue(vault, node, &window.folder("queued")).await;
        tokio::time::sleep(Duration::from_millis(2200)).await;
        window.telegram.hold_downloads(false);
        let report = window.reply(export).await.unwrap();
        assert_eq!(report["complete"], true);
        window.queue_ended().await;
        let empty = window.position("an empty queue after one", {
            let queued = Cell::new(false);
            move |said| match said {
                Said::State(state) if state.pending_downloads == Some(1) => {
                    queued.set(true);
                    false
                }
                Said::State(state) => queued.get() && state.pending_downloads == Some(0),
                _ => false,
            }
        });
        assert!(empty < window.finished(export));
    })
    .await;
}

/// What it left on the drive goes when the drive is back.
#[tokio::test]
async fn an_export_cancelled_while_its_folder_is_away_is_cleared_later() {
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        let (export, root) = window.held_export().await;
        let blob = manifest(&root).entries[0].blob_id.unwrap();
        std::fs::write(root.join(format!(".gramvault-{blob}.part")), b"he").unwrap();
        // The drive goes, with the folder the export was made in.
        let (drive, away) = (root.parent().unwrap(), window.root.path().join("away"));
        std::fs::rename(drive, &away).unwrap();
        let going = window.export_in("away").await;
        let id = serde_json::from_value(going["id"].clone()).unwrap();
        let cancel = Command::CancelExport { export: id };
        assert_eq!(window.ask(cancel).await.unwrap()["cancelled"], true);
        assert_eq!(window.reply(export).await.unwrap()["cancelled"], true);
        assert!(window.exports().await.is_empty());
        std::fs::rename(&away, drive).unwrap();
        assert_eq!(files(&root), 2);
        window.ask(Command::OpenVault).await.unwrap();
        assert!(window.exports().await.is_empty());
        window
            .until("only the manifest", |_| files(&root) == 1)
            .await;
        window
            .until("nothing noted", |window| export_notes(&window.data()) == 0)
            .await;
        assert_eq!(manifest(&root).summary.cancelled, 1);
    })
    .await;
    assert_eq!(export_notes(&window.data()), 0);
}

/// Only what GramVault left there goes, not a file of the user named alike.
#[tokio::test]
async fn an_exported_file_named_like_a_leftover_stays() {
    session(async |window| {
        let vault = window.archive().await;
        let name = ".gramvault-manifest-abc123";
        window.upload(vault, name, b"hello").await;
        window.upload(vault, "z.txt", b"world").await;
        let (_, root) = window.held_export().await;
        window.ask(Command::OpenVault).await.unwrap();
        std::fs::write(root.join(".gramvault-manifest-AAAAAA"), b"{").unwrap();
        std::fs::write(root.join(name), b"hello").unwrap();
        window.ask(Command::OpenVault).await.unwrap();
        window.telegram.hold_downloads(false);
        window.resumed_export_ends().await;
        assert!(manifest(&root).complete);
        assert_eq!(files(&root), 3);
    })
    .await;
}

/// Small files come one right after the other: the commands get in between.
#[tokio::test]
async fn an_export_of_many_small_files_lets_the_commands_in() {
    session(async |window| {
        let vault = window.archive().await;
        for index in 0..8 {
            window
                .upload(vault, &format!("{index}.txt"), b"hello")
                .await;
        }
        let destination = window.folder("exported");
        let export = window.send(Command::ExportVault { destination });
        let mut seen = std::collections::BTreeSet::new();
        while window.replies(export).is_empty() {
            for export in window.exports().await {
                seen.insert(export["done"].as_u64());
            }
        }
        assert!(seen.len() > 3, "{seen:?}");
        let report = window.reply(export).await.unwrap();
        assert_eq!(
            (&report["complete"], &report["ok"]),
            (&json!(true), &json!(8))
        );
    })
    .await;
}

/// A folder of the network on a computer that is off keeps whoever looks at
/// it waiting for 20 seconds. The commands never are.
#[tokio::test]
async fn a_folder_that_does_not_answer_does_not_hold_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        let folder = |name: &str| window.folder(name);
        let answered = async || {
            for _ in 0..3 {
                let asked = Instant::now();
                window.ask(Command::Transfers).await.unwrap();
                assert!(asked.elapsed() < Duration::from_secs(1));
                tokio::time::sleep(READ_POLL).await;
            }
        };

        let queued = folder("queued");
        let silent = silence(&queued);
        window.queue(vault, node, &queued).await;
        answered().await;
        assert_eq!(window.state().pending_downloads, Some(1));
        drop(silent);
        window.queue_ended().await;
        assert_eq!(std::fs::read(queued.join("a.txt")).unwrap(), b"hello");

        let one = folder("one");
        let silent = silence(&one);
        let destination = Some(one.clone());
        let download = window.send(Command::DownloadFile { node, destination });
        answered().await;
        assert!(window.replies(download).is_empty());
        // The queue goes on meanwhile, in a folder that answers.
        let other = folder("other");
        window.queue(vault, node, &other).await;
        window.queue_ended().await;
        assert_eq!(std::fs::read(other.join("a.txt")).unwrap(), b"hello");
        assert!(window.replies(download).is_empty());
        drop(silent);
        window.reply(download).await.unwrap();
        assert_eq!(std::fs::read(one.join("a.txt")).unwrap(), b"hello");

        let destination = folder("exported");
        let silent = silence(&destination);
        let export = window.send(Command::ExportVault { destination });
        answered().await;
        assert!(window.replies(export).is_empty());
        drop(silent);
        assert_eq!(window.reply(export).await.unwrap()["complete"], true);
    })
    .await;
}

#[tokio::test]
async fn what_goes_on_in_a_folder_that_does_not_answer_can_be_cancelled() {
    session(async |window| {
        let vault = window.archive().await;
        let node = window.upload(vault, "a.txt", b"hello").await;
        for works in [0, 1] {
            let folder = window.folder("queued");
            hold::after(works);
            window.queue(vault, node, &folder).await;
            window.slow_disk().await;
            let silent = silence(&folder);
            tokio::time::sleep(READ_POLL * 2).await;
            let transfers = window.ask(Command::Transfers).await.unwrap();
            let job = &transfers["downloads"]["active"][0]["id"];
            let job = serde_json::from_value(job.clone()).unwrap();
            let asked = Instant::now();
            let cancelled = window.ask(Command::CancelDownload { job }).await.unwrap();
            assert_eq!(cancelled["cancelled"], true);
            window.queue_ended().await;
            assert!(asked.elapsed() < Duration::from_secs(2));
            hold::set(false);
            drop(silent);
            window
                .until("an empty folder", |_| files(&folder) == 0)
                .await;
        }
        let (export, root) = window.held_export().await;
        window.telegram.hold_downloads(false);
        let silent = silence(&root);
        tokio::time::sleep(READ_POLL * 2).await;
        let running = window.exports().await[0]["id"].clone();
        let id = serde_json::from_value(running).unwrap();
        let asked = Instant::now();
        window
            .ask(Command::CancelExport { export: id })
            .await
            .unwrap();
        assert!(asked.elapsed() < Duration::from_secs(2));
        assert_eq!(window.reply(export).await.unwrap()["cancelled"], true);
        drop(silent);
        window
            .until("a cleared folder", |window| {
                export_notes(&window.data()) == 0
            })
            .await;
        assert_eq!(files(&root), 1);
        assert_eq!(manifest(&root).summary.cancelled, 1);
    })
    .await;
}

/// Closing does not wait for it either, and the export goes on later.
#[tokio::test]
async fn an_export_whose_folder_does_not_answer_goes_on_when_it_does() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
        let (_, root) = window.held_export().await;
        window.telegram.hold_downloads(false);
        let silent = silence(&root);
        let asked = Instant::now();
        window.ask(Command::OpenVault).await.unwrap();
        assert!(asked.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(READ_POLL * 3).await;
        assert_eq!(window.background(EXPORT), 0);
        drop(silent);
        window.resumed_export_ends().await;
        assert!(manifest(&root).complete);
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"hello");
        assert_eq!(files(&root), 2);
    })
    .await;
}

/// Encrypted archives need the system to protect their key, and only Windows
/// does it without a desktop session.
#[cfg(windows)]
mod encrypted {
    use super::*;
    use gramvault_protocol::crypto::{ArchiveKey, ExposeSecret, SEAL_OVERHEAD};

    const PASSWORD: &str = "a password for tests";
    const SMALL: &[u8] = b"a small file to be kept secret";
    const LARGE: &[u8] = b"a larger file, stored in several parts, also secret";

    impl Window {
        async fn encrypted_archive(&self) -> VaultId {
            let encryption = json!({
                "password": PASSWORD,
                "recovery_key": ArchiveKey::generate().recovery_key().expose_secret(),
                "recovery_saved": true,
            });
            let made = self
                .ask(Command::CreateArchive {
                    title: "Test".into(),
                    description: None,
                    encryption: Some(serde_json::from_value(encryption).unwrap()),
                })
                .await
                .unwrap();
            assert_eq!(made["created"], true);
            self.until("the check at opening", |window| {
                window.background(STARTUP_CHECK) == 1
            })
            .await;
            let state = self.state();
            assert!(state.vault_encrypted);
            VaultId::from_uuid(state.selection.unwrap().vault_id).unwrap()
        }

        /// An export closed with the small file written and the large one not.
        async fn half_exported(&self) -> (VaultId, PathBuf) {
            let vault = self.encrypted_archive().await;
            self.upload(vault, "a.txt", SMALL).await;
            // One document takes 40 bytes of a file, once sealed.
            crate::vault::PARTS.set(Some((40 + SEAL_OVERHEAD + 16, 20)));
            let sent = self.telegram.asked("sendMessage");
            self.upload(vault, "b.txt", LARGE).await;
            crate::vault::PARTS.set(None);
            // Three parts and the event at least.
            assert!(self.telegram.asked("sendMessage") - sent >= 4);
            assert!(!self.telegram.holds(b"secret"));
            hold::after(2);
            let destination = self.folder("exported");
            self.send(Command::ExportVault { destination });
            self.until("a work on the disk", |_| hold::waiting() == 1)
                .await;
            self.telegram.hold_downloads(true);
            hold::set(false);
            let deadline = Instant::now() + LIMIT;
            let export = loop {
                let export = self.export_in("running").await;
                if export["done"] == 1 {
                    break export;
                }
                assert!(Instant::now() < deadline, "never one file: {export}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            };
            (vault, PathBuf::from(export["folder"].as_str().unwrap()))
        }
    }

    /// Whole, readable and with nothing else in the folder.
    fn readable(root: &Path) {
        assert!(manifest(root).complete);
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), SMALL);
        assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), LARGE);
        assert_eq!(files(root), 3);
    }

    #[tokio::test]
    async fn an_export_goes_on_when_the_app_starts_again() {
        let mut going = None;
        let (_, window) = session(async |window| {
            going = Some(window.half_exported().await);
        })
        .await;
        let (vault, root) = going.unwrap();
        assert_eq!(manifest(&root).summary.pending, 1);
        let (_, window) = reopened(window, async |window| {
            window.start(vault).await;
            let export = window.export_in("running").await;
            assert_eq!((&export["done"], &export["total"]), (&json!(1), &json!(2)));
            window.telegram.hold_downloads(false);
            window.resumed_export_ends().await;
        })
        .await;
        readable(&root);
        assert_eq!(export_notes(&window.data()), 0);
    }

    /// Without its key on this PC the archive stays closed, and so does its
    /// export, until the password is given.
    #[tokio::test]
    async fn an_export_waits_for_the_password() {
        let mut going = None;
        let (_, window) = session(async |window| {
            going = Some(window.half_exported().await);
        })
        .await;
        let (vault, root) = going.unwrap();
        let account = super::super::telegram::ACCOUNT;
        crate::archive_key::forget_account(&window.data(), account).unwrap();
        let (_, window) = reopened(window, async |window| {
            window.telegram.hold_downloads(false);
            let started = window.ask(Command::Start { chat_id: None }).await.unwrap();
            assert_eq!(started["opened"], false);
            let genesis = started["needs_unlock"]["genesis_hash"].as_str().unwrap();
            let unlock = |value: &str| Command::UnlockArchive {
                confirm_chat_id: CHAT,
                genesis_hash: genesis.to_owned(),
                previous_writer_stopped: false,
                recovery_key: false,
                value: value.to_owned().into(),
            };
            assert!(window.ask(unlock("not the password")).await.is_err());
            tokio::time::sleep(READ_POLL * 2).await;
            assert_eq!(window.background(EXPORT), 0);
            assert_eq!(export_notes(&window.data()), 1);
            assert!(!root.join("b.txt").exists());
            window.ask(unlock(PASSWORD)).await.unwrap();
            assert_eq!(window.state().selection.unwrap().vault_id, vault.as_uuid());
            window.resumed_export_ends().await;
        })
        .await;
        readable(&root);
        assert_eq!(export_notes(&window.data()), 0);
    }
}

/// The same for a synced folder: while its files are queued, and while they
/// are copied to be sent.
#[tokio::test]
async fn a_synced_folder_that_does_not_answer_does_not_hold_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        let source = window.folder("synced");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(source.join(name), name).unwrap();
        }
        let mut run = window.sync(vault, &source);
        let quick = async |run: &mut Run| {
            for _ in 0..3 {
                let asked = Instant::now();
                let result = window.sync_step(vault, run).await.unwrap();
                window.ask(Command::Transfers).await.unwrap();
                assert!(asked.elapsed() < Duration::from_secs(1));
                assert!(result.handled.is_empty() && result.finished.is_empty());
                tokio::time::sleep(READ_POLL).await;
            }
        };

        let silent = silence(&source);
        quick(&mut run).await;
        drop(silent);
        while window
            .sync_step(vault, &mut run)
            .await
            .unwrap()
            .handled
            .is_empty()
        {
            tokio::time::sleep(READ_POLL).await;
        }

        let silent = silence(&source);
        quick(&mut run).await;
        assert_eq!(run.outstanding(), 2);
        drop(silent);
        while window.sync_step(vault, &mut run).await.is_some() {
            tokio::time::sleep(READ_POLL).await;
        }
        assert_eq!((run.uploaded, run.left.len()), (2, 0));
    })
    .await;
}

/// A folder with `count` files, ten in each of its folders.
fn folder_of(window: &Window, name: &str, count: usize) -> PathBuf {
    let source = window.folder(name);
    for n in 0..count {
        let inside = source.join(format!("d{}", n / 10));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(inside.join(format!("{n}.txt")), format!("{n}")).unwrap();
    }
    source
}

impl Window {
    fn import(&self, path: PathBuf) -> u32 {
        let paths = vec![path];
        self.send(Command::ImportPaths {
            paths,
            parent: None,
        })
    }

    /// How many files called `<number>.txt` the archive has.
    fn numbered(&self, vault: VaultId) -> usize {
        let paths = gramvault_platform::paths::AppPaths::for_vault(
            &self.data(),
            super::telegram::ACCOUNT,
            vault.as_uuid(),
        )
        .unwrap();
        let reader = gramvault_catalog::CatalogReader::open(&paths.catalog.join("catalog.sqlite3"));
        let tree = reader.unwrap().tree(vault).unwrap();
        let names = tree.iter().filter_map(|entry| entry.node.name.as_ref());
        names.filter(|name| name.as_str().ends_with(".txt")).count()
    }

    async fn all_uploaded(&self, vault: VaultId, files: usize) {
        self.until("the uploads", |window| {
            window.state().pending_operations == Some(0) && window.numbered(vault) == files
        })
        .await;
    }
}

#[tokio::test]
async fn a_folder_is_read_and_queued_beside_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        let source = folder_of(window, "big", 60);
        let import = window.import(source);
        for _ in 0..3 {
            window.ask(Command::Transfers).await.unwrap();
            assert!(window.replies(import).is_empty(), "still being read");
        }
        let report = window.reply(import).await.unwrap();
        assert_eq!(
            (&report["folders"], &report["skipped"]),
            (&json!(1), &json!([]))
        );
        window.all_uploaded(vault, 60).await;
        assert_eq!(notes(&window.data(), "imports.json"), 0);
    })
    .await;
}

#[tokio::test]
async fn an_upload_from_a_folder_that_does_not_answer_does_not_hold_the_commands() {
    session(async |window| {
        let vault = window.archive().await;
        // Enough that the reading is not over before the folder goes silent again.
        let source = folder_of(window, "share/big", 200);
        let share = window.folder("share");
        let answered = async |import| {
            for _ in 0..3 {
                let asked = Instant::now();
                window.ask(Command::Transfers).await.unwrap();
                assert!(asked.elapsed() < Duration::from_secs(1));
                assert!(window.replies(import).is_empty());
                tokio::time::sleep(READ_POLL).await;
            }
        };
        // Before it is read, and while it is.
        let silent = silence(&share);
        let import = window.import(source.clone());
        answered(import).await;
        drop(silent);
        window
            .until("the reading", |window| {
                notes(&window.data(), "imports.json") == 1
            })
            .await;
        let silent = silence_at_next_look(&share);
        answered(import).await;
        drop(silent);
        let report = window.reply(import).await.unwrap();
        assert_eq!(
            (&report["folders"], &report["skipped"]),
            (&json!(1), &json!([]))
        );
        // All of it is queued; sending so many would take too long here.
        window
            .until("the queue", |window| {
                let queued = window.state().pending_operations.unwrap_or(0);
                queued as usize + window.numbered(vault) >= 200
            })
            .await;

        // Not there at all.
        let gone = window.root.path().join("nowhere").join("big");
        let report = window.reply(window.import(gone)).await.unwrap();
        assert_eq!(report["skipped"][0]["reason"], "away");
    })
    .await;
}

impl Window {
    /// Once some of its files are found.
    async fn reading(&self) -> crate::vault::ReadingImport {
        self.shown("the reading", |now| {
            now.reading.first().is_some_and(|import| import.files > 0)
        })
        .await;
        self.state().reading.remove(0)
    }

    async fn cancel_import(&self, import: gramvault_domain::JobId) -> Value {
        self.ask(Command::CancelImport { import }).await.unwrap()
    }
}

#[tokio::test]
async fn an_upload_cancelled_while_it_is_read_leaves_nothing() {
    session(async |window| {
        let vault = window.archive().await;
        let other = window.folder("other").join("1.txt");
        std::fs::write(&other, "1").unwrap();
        let other = window.import(other);
        let import = window.import(folder_of(window, "big", 400));
        window
            .until("its folder", |window| {
                window
                    .state()
                    .reading
                    .iter()
                    .any(|one| one.name == "big" && one.files > 20)
            })
            .await;
        let reading = window
            .state()
            .reading
            .into_iter()
            .find(|one| one.name == "big")
            .unwrap();
        assert!(!reading.cancelling && reading.more == 0);
        // Shown as one: its files are not in the list.
        let list = window.ask(Command::Transfers).await.unwrap();
        let active = list["active"].as_array().unwrap();
        assert!(
            active.iter().any(|entry| entry["reading"] == true),
            "{list}"
        );
        assert!(window.replies(import).is_empty(), "still being read");

        assert_eq!(
            window.cancel_import(reading.id).await,
            json!({ "cancelled": true })
        );
        // The commands go on, and its files are not listed one by one.
        let mut looks = 0;
        while window.replies(import).is_empty() {
            let list = window.ask(Command::Transfers).await.unwrap();
            let recent = list["recent"].as_array().unwrap();
            assert!(
                recent.iter().all(|entry| entry["stage"] != "cancelled"),
                "{list}"
            );
            looks += 1;
        }
        assert!(looks > 1, "over before a look");
        let report = window.reply(import).await.unwrap();
        assert_eq!(
            report,
            json!({ "cancelled": true, "files": 0, "folders": 0 })
        );
        assert_eq!(
            window.cancel_import(reading.id).await,
            json!({ "cancelled": false })
        );

        window.reply(other).await.unwrap();
        window.all_uploaded(vault, 1).await;
        assert!(window.node(vault, "big").is_none());
        assert!(window.state().reading.is_empty());
        assert_eq!(notes(&window.data(), "imports.json"), 0);
        // Thousands of cancelled files would hide everything else.
        let list = window.ask(Command::Transfers).await.unwrap();
        assert!(
            list["recent"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["stage"] != "cancelled"),
            "{list}"
        );

        // The same folder can be uploaded again.
        let again = window.import(folder_of(window, "big", 20));
        window.reply(again).await.unwrap();
        window
            .until("the folder", |window| window.node(vault, "big").is_some())
            .await;
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_upload_cut_short_by_the_closing_is_cancelled_at_the_next_opening() {
    let mut vault = None;
    let (_, window) = session(async |window| {
        vault = Some(window.archive().await);
        window.import(folder_of(window, "big", 1000));
        // Enough that they are not all taken back before the closing.
        window
            .shown("most files", |now| {
                now.reading.first().is_some_and(|one| one.files > 300)
            })
            .await;
        let reading = window.reading().await;
        window.cancel_import(reading.id).await;
    })
    .await;
    let vault = vault.unwrap();
    assert_eq!(notes(&window.data(), "imports.json"), 1);

    reopened(window, async |window| {
        window.start(vault).await;
        window
            .until("the end", |window| window.background("import_paths") == 1)
            .await;
        window.all_uploaded(vault, 0).await;
        assert!(window.node(vault, "big").is_none());
        assert_eq!(notes(&window.data(), "imports.json"), 0);
    })
    .await;
}

/// Its folder is not needed to take back what was queued.
#[tokio::test]
async fn an_upload_is_cancelled_also_when_its_folder_does_not_answer() {
    session(async |window| {
        let vault = window.archive().await;
        let source = folder_of(window, "share/big", 200);
        let share = window.folder("share");
        let import = window.import(source);
        let reading = window.reading().await;
        let silent = silence_at_next_look(&share);
        tokio::time::sleep(READ_POLL * 2).await;
        window.cancel_import(reading.id).await;
        let report = window.reply(import).await.unwrap();
        assert_eq!(report["cancelled"], true);
        drop(silent);
        window
            .until("the queue", |window| {
                window.state().pending_operations == Some(0)
            })
            .await;
        // Some may have been sent while nothing answered: those stay.
        assert_eq!(report["files"], window.numbered(vault));
    })
    .await;
}

/// A folder made meanwhile inside one of the upload's keeps it.
#[tokio::test]
async fn a_cancelled_upload_leaves_the_folders_something_else_is_in() {
    session(async |window| {
        let vault = window.archive().await;
        let import = window.import(folder_of(window, "big", 400));
        let reading = window.reading().await;
        let derived = crate::folders::derived;
        let job = gramvault_domain::JobId::from_bytes(derived(reading.id, b"job", "0")).unwrap();
        let parent = NodeId::from_bytes(derived(job, b"node", "")).unwrap();
        let name = "mine".to_owned();
        let parent = Some(parent);
        window
            .ask(Command::CreateFolder { parent, name })
            .await
            .unwrap();
        window.cancel_import(reading.id).await;
        let report = window.reply(import).await.unwrap();
        assert_eq!(
            report,
            json!({ "cancelled": true, "files": 0, "folders": 1 })
        );
        window
            .until("the folder", |window| window.node(vault, "mine").is_some())
            .await;
        assert!(window.node(vault, "big").is_some());
        assert_eq!(window.numbered(vault), 0);
    })
    .await;
}

#[tokio::test]
async fn an_upload_cut_short_by_the_closing_goes_on_without_doubles() {
    let mut vault = None;
    let (_, window) = session(async |window| {
        vault = Some(window.archive().await);
        window.import(folder_of(window, "big", 60));
        window
            .until("the reading", |window| {
                notes(&window.data(), "imports.json") == 1
            })
            .await;
    })
    .await;
    let vault = vault.unwrap();
    assert_eq!(notes(&window.data(), "imports.json"), 1);
    assert!(window.numbered(vault) < 60);

    reopened(window, async |window| {
        window.start(vault).await;
        window
            .until("the rest", |window| window.background("import_paths") == 1)
            .await;
        window.all_uploaded(vault, 60).await;
        assert_eq!(notes(&window.data(), "imports.json"), 0);
        // Nothing is left that would keep the folder from being moved.
        let node = window.node(vault, "big").unwrap();
        let name = "moved".to_owned();
        window.ask(Command::Rename { node, name }).await.unwrap();
    })
    .await;
}

impl Window {
    /// The switch of the Settings.
    async fn read_saved(&self, on: bool) {
        let auto = None;
        self.ask(Command::ReadSaved { on, auto }).await.unwrap();
    }

    /// Files of the Saved Messages before a message, and where to go on.
    async fn saved_page(&self, before: Option<i64>) -> (Vec<Value>, Option<i64>) {
        self.read_saved(true).await;
        let (mut files, mut before) = (Vec::new(), before);
        for _ in 0..30 {
            let page = self.ask(saved_files(before)).await.unwrap();
            files.extend(page["files"].as_array().unwrap().clone());
            before = page["next"].as_i64();
            if before.is_none() {
                break;
            }
        }
        (files, before)
    }

    async fn start_saved(&self, vault_id: VaultId, files: &[(i64, &str)]) -> Value {
        self.start_saved_in(vault_id, files, None, &[])
            .await
            .unwrap()
    }

    async fn start_saved_in(
        &self,
        vault_id: VaultId,
        files: &[(i64, &str)],
        parent: Option<NodeId>,
        own: &[&str],
    ) -> Result<Value, UserError> {
        self.read_saved(true).await;
        let file = |(message, name): &(i64, &str)| {
            let name = gramvault_domain::LogicalName::new(*name).unwrap();
            crate::vault::SavedChoice {
                message: *message,
                name,
                size: 5,
            }
        };
        let files = files.iter().map(file).collect();
        let name = |name: &&str| gramvault_domain::LogicalName::new(*name).unwrap();
        self.ask(Command::StartSaved {
            vault_id,
            chat: None,
            parent,
            own: own.iter().map(name).collect(),
            auto: false,
            files,
        })
        .await
    }

    /// The other switch of the Settings, turned on at `since` for an archive.
    async fn auto_saved(&self, vault_id: VaultId, since: u64) {
        let auto = Some(crate::vault::AutoSaved { vault_id, since });
        let on = true;
        self.ask(Command::ReadSaved { on, auto }).await.unwrap();
    }

    /// Names the files that came by themselves as the window does. How many
    /// are imported.
    async fn name_new(&self, vault_id: VaultId) -> usize {
        let new = self.ask(Command::NewSaved { vault_id }).await.unwrap();
        let files = new["files"].as_array().unwrap();
        let files = files.iter().map(|file| crate::vault::SavedChoice {
            message: file["message"].as_i64().unwrap(),
            name: gramvault_domain::LogicalName::new(file["name"].as_str().unwrap()).unwrap(),
            size: file["size"].as_u64().unwrap(),
        });
        let files: Vec<_> = files.collect();
        let start = Command::StartSaved {
            vault_id,
            chat: None,
            parent: None,
            own: vec![gramvault_domain::LogicalName::new("Saved Messages").unwrap()],
            auto: true,
            files,
        };
        let added = self.ask(start).await.unwrap()["added"].as_u64().unwrap();
        usize::try_from(added).unwrap()
    }

    /// The folder a file or folder of the archive is in.
    fn parent(&self, vault: VaultId, name: &str) -> Option<NodeId> {
        let paths = gramvault_platform::paths::AppPaths::for_vault(
            &self.data(),
            super::telegram::ACCOUNT,
            vault.as_uuid(),
        );
        let catalog = paths.unwrap().catalog.join("catalog.sqlite3");
        let reader = gramvault_catalog::CatalogReader::open(&catalog).unwrap();
        let mut nodes = reader.tree(vault).unwrap().into_iter();
        let named = |node: &gramvault_domain::Node| {
            (node.name.as_ref()).is_some_and(|found| found.as_str() == name)
        };
        nodes
            .find(|entry| named(&entry.node))
            .and_then(|entry| entry.node.parent_id)
    }

    /// How many files found by themselves wait for a name; None when turned
    /// off, or before the first look.
    fn auto_noted(&self, vault: VaultId) -> Option<usize> {
        let notes = std::fs::read(self.saved_folder(vault).0).ok()?;
        let notes: Value = serde_json::from_slice(&notes).ok()?;
        Some(notes[0]["auto"]["found"].as_array()?.len())
    }

    async fn saved_status(&self) -> Value {
        self.ask(Command::SavedStatus).await.unwrap()
    }

    /// The state of each file, in the order they are brought in.
    async fn saved_states(&self) -> Vec<String> {
        let status = self.saved_status().await;
        let items = status["items"].as_array().unwrap().iter();
        let state = |item: &Value| item["state"].as_str().unwrap().to_owned();
        items.map(state).collect()
    }

    async fn saved_downloading(&self) {
        while !(self.saved_states().await.iter()).any(|state| state == "downloading") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn saved_ended(&self) {
        self.until("the end of the import", |window| {
            window.background(SAVED_IMPORT) == 1
        })
        .await;
    }

    /// Its notes, and the folder of the copies.
    fn saved_folder(&self, vault: VaultId) -> (std::path::PathBuf, std::path::PathBuf) {
        let paths = gramvault_platform::paths::AppPaths::for_vault(
            &self.data(),
            super::telegram::ACCOUNT,
            vault.as_uuid(),
        );
        let paths = paths.unwrap();
        let notes = paths.config.join("saved-messages.json");
        (notes, paths.vault_root.join("saved-messages"))
    }

    /// The copies kept on this PC on the way.
    fn saved_copies(&self, vault: VaultId) -> usize {
        std::fs::read_dir(self.saved_folder(vault).1).map_or(0, Iterator::count)
    }
}

#[tokio::test]
async fn saved_messages_are_listed_from_the_newest_through_short_pages() {
    session(async |window| {
        window.archive().await;
        let first = window.telegram.save_file("old.txt", b"older");
        for _ in 0..4 {
            window.telegram.save_text();
        }
        let last = window.telegram.save_file("new.txt", b"newer");
        let (files, next) = window.saved_page(None).await;
        let of = |file: &Value| file["message"].as_i64().unwrap();
        assert_eq!(files.iter().map(of).collect::<Vec<_>>(), [last, first]);
        assert_eq!((&files[0]["name"], next), (&json!("new.txt"), None));
        // Texts cost nothing, however many: one look for each kind of file, and
        // one more where there were some.
        for _ in 0..20 {
            window.telegram.save_text();
        }
        let before = window.telegram.asked("searchChatMessages");
        assert_eq!(window.saved_page(None).await.0.len(), 2);
        assert_eq!(window.telegram.asked("searchChatMessages") - before, 6);
        assert_eq!(window.saved_page(Some(last)).await.0.len(), 1);
        // After an error the list goes on from where it was.
        for at in 0..8 {
            window.telegram.save_file(&format!("{at}.txt"), b"more.");
        }
        let page = async |before| window.ask(saved_files(before)).await;
        let (mut found, mut before, mut refused) = (Vec::new(), None, 0);
        loop {
            if found.len() == 3 && refused == 0 {
                window.telegram.flood("searchChatMessages", 1);
                assert!(page(before).await.is_err());
                refused += 1;
                continue;
            }
            let read = page(before).await.unwrap();
            found.extend(read["files"].as_array().unwrap().iter().map(of));
            before = read["next"].as_i64();
            if before.is_none() {
                break;
            }
        }
        assert_eq!((found.len(), refused), (10, 1));
        assert!(found.is_sorted_by(|a, b| a > b));
    })
    .await;
}

#[tokio::test]
async fn saved_messages_are_brought_in_from_the_newest_and_stay_on_telegram() {
    session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"mine").await;
        let old = window.telegram.save_file("a.txt", b"first");
        let twin = window.telegram.save_file("a.txt", b"other");
        window.telegram.hold_downloads(true);
        let names = [(old, "a.txt"), (twin, "a.txt")];
        assert_eq!(window.start_saved(vault, &names).await["added"], 2);
        let status = window.saved_status().await;
        assert_eq!(status["items"][0]["message"], twin, "the newest first");
        // The commands go on, and choosing one twice does nothing.
        window.ask(Command::Transfers).await.unwrap();
        assert_eq!(window.start_saved(vault, &names).await["added"], 0);
        let state = |snapshot: &Snapshot| {
            snapshot
                .saved
                .as_ref()
                .map(|saved| (saved.done, saved.total))
        };
        window
            .shown("the import", |now| state(now) == Some((0, 2)))
            .await;
        window.telegram.hold_downloads(false);
        window.saved_ended().await;
        window.all_uploaded(vault, 3).await;
        assert!(window.node(vault, "a (2).txt").is_some());
        assert!(window.node(vault, "a (3).txt").is_some());
        window.shown("the end", |now| now.saved.is_none()).await;
        assert_eq!(
            (window.saved_copies(vault), window.telegram.saved()),
            (0, 2)
        );
        assert_eq!(
            window.background(BACKGROUND_DRAIN),
            1,
            "told once, at the end"
        );

        // Known the next time, as long as the archive has it.
        let (files, _) = window.saved_page(None).await;
        assert!(files.iter().all(|file| file["imported"] == true));
        assert_eq!(window.start_saved(vault, &names).await["added"], 0);
        let node = window.node(vault, "a (2).txt");
        let nodes = Vec::new();
        window.ask(Command::Trash { node, nodes }).await.unwrap();
        window
            .shown("the trash", |now| now.pending_operations == Some(0))
            .await;
        let (files, _) = window.saved_page(None).await;
        assert_eq!(files[0]["imported"], false);
    })
    .await;
}

/// Its folder is made once, also when more files are chosen before it is on
/// the channel, and the one of the user is used.
#[tokio::test]
async fn saved_messages_go_into_their_own_folder() {
    const OWN: [&str; 2] = ["Messaggi salvati", "Saved Messages"];
    session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        let two = window.telegram.save_file("2.txt", b"two..");
        let three = window.telegram.save_file("3.txt", b"three");
        let four = window.telegram.save_file("4.txt", b"four.");
        window.telegram.hold_sends(true);
        for file in [(one, "1.txt"), (two, "2.txt")] {
            let added = window.start_saved_in(vault, &[file], None, &OWN).await;
            assert_eq!(added.unwrap()["added"], 1);
        }
        // Until the folder is there nothing goes wrong.
        tokio::time::sleep(READ_POLL * 3).await;
        assert_eq!(window.saved_states().await, ["waiting", "waiting"]);
        window.telegram.hold_sends(false);
        window.saved_ended().await;
        window.shown("the end", |now| now.saved.is_none()).await;
        let folder = window.node(vault, OWN[0]);
        assert!(folder.is_some());
        assert_eq!(window.parent(vault, "1.txt"), folder);
        assert_eq!(window.parent(vault, "2.txt"), folder);

        // The same in the other language, as on another PC.
        let names = [OWN[1], OWN[0]];
        let file = [(three, "3.txt")];
        let added = window.start_saved_in(vault, &file, None, &names).await;
        assert_eq!(added.unwrap()["added"], 1);
        window
            .until("the third", |window| window.node(vault, "3.txt").is_some())
            .await;
        assert_eq!(window.parent(vault, "3.txt"), folder);
        assert_eq!(window.node(vault, OWN[1]), None);

        // Into folders just made, one inside the other, that the archive does
        // not have yet.
        window.telegram.hold_sends(true);
        let mut made = None;
        for name in ["Mine", "Inner"] {
            let (parent, name) = (made, name.to_owned());
            let folder = window.ask(Command::CreateFolder { parent, name }).await;
            made = serde_json::from_value(folder.unwrap()["node"].clone()).unwrap();
        }
        let file = [(four, "4.txt")];
        let added = window.start_saved_in(vault, &file, made, &[]).await;
        assert_eq!(added.unwrap()["added"], 1);
        window.telegram.hold_sends(false);
        window
            .until("the fourth", |window| window.node(vault, "4.txt").is_some())
            .await;
        assert_eq!(window.parent(vault, "4.txt"), made);
        assert_eq!(window.parent(vault, "Inner"), window.node(vault, "Mine"));

        // No folder, no import.
        let nowhere = Some(NodeId::new_random());
        let file = [(one, "1.txt")];
        let refused = window.start_saved_in(vault, &file, nowhere, &[]).await;
        assert!(refused.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_paused_import_stays_paused_after_a_restart_and_then_goes_on() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        let two = window.telegram.save_file("2.txt", b"two..");
        window.telegram.hold_downloads(true);
        window
            .start_saved(vault, &[(one, "1.txt"), (two, "2.txt")])
            .await;
        window.saved_downloading().await;
        window
            .ask(Command::PauseSaved {
                vault_id: vault,
                paused: true,
            })
            .await
            .unwrap();
        assert!(window.telegram.asked("cancelDownloadFile") > 0);
        window.telegram.hold_downloads(false);
        tokio::time::sleep(READ_POLL * 3).await;
        assert_eq!(window.saved_states().await, ["waiting", "waiting"]);
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    reopened(window, async |window| {
        window.start(vault).await;
        window
            .shown("the pause", |now| {
                now.saved.as_ref().is_some_and(|saved| saved.paused)
            })
            .await;
        tokio::time::sleep(READ_POLL * 3).await;
        assert_eq!(window.saved_states().await, ["waiting", "waiting"]);
        window
            .ask(Command::PauseSaved {
                vault_id: vault,
                paused: false,
            })
            .await
            .unwrap();
        window.saved_ended().await;
        window.all_uploaded(vault, 2).await;
        assert_eq!(window.saved_copies(vault), 0);
    })
    .await;
}

/// The pause stops what Telegram is sending, also after a restart.
#[tokio::test]
async fn a_pause_stops_the_uploads_of_an_import() {
    let mut told = None;
    let pause = |vault_id, paused| Command::PauseSaved { vault_id, paused };
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        let two = window.telegram.save_file("2.txt", b"two..");
        window.telegram.hold_sends(true);
        let files = [(one, "1.txt"), (two, "2.txt")];
        window.start_saved(vault, &files).await;
        window
            .shown("the uploads", |now| now.pending_operations == Some(2))
            .await;
        window
            .until("the sends", |window| window.telegram.sending() == 2)
            .await;
        window.ask(pause(vault, true)).await.unwrap();
        window
            .until("the stop", |window| window.telegram.sending() == 0)
            .await;
        window
            .shown("nothing to do", |now| {
                let saved = now.saved.as_ref();
                now.pending_operations == Some(0)
                    && saved.is_some_and(|saved| saved.paused && saved.queued == 0)
            })
            .await;
        // The other uploads go on.
        window.telegram.hold_sends(false);
        window.upload(vault, "mine.txt", b"mine").await;
        assert_eq!(window.numbered(vault), 1);
        let list = window.ask(Command::Transfers).await.unwrap();
        let active = list["active"].as_array().unwrap();
        assert_eq!(active.len(), 2);
        assert!(active.iter().all(|entry| entry["saved"] == true));
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    reopened(window, async |window| {
        window.start(vault).await;
        tokio::time::sleep(READ_POLL * 3).await;
        assert_eq!(window.saved_states().await, ["uploading", "uploading"]);
        assert_eq!(window.state().pending_operations, Some(0));
        window.ask(pause(vault, false)).await.unwrap();
        window.saved_ended().await;
        window.all_uploaded(vault, 3).await;
        assert_eq!(window.saved_copies(vault), 0);
    })
    .await;
}

/// An upload from the command line (#128) sends what the app left queued, and
/// leaves it the import of the Saved Messages, paused or not: only the app
/// knows whether it may go on.
#[tokio::test]
async fn an_upload_without_the_app_leaves_it_the_saved_messages() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        window.telegram.hold_sends(true);
        window.start_saved(vault, &[(one, "1.txt")]).await;
        window
            .until("the send", |window| window.telegram.sending() == 1)
            .await;
        let pause = Command::PauseSaved {
            vault_id: vault,
            paused: true,
        };
        window.ask(pause).await.unwrap();
        window
            .until("the stop", |window| window.telegram.sending() == 0)
            .await;
        window
            .shown("nothing to do", |now| now.pending_operations == Some(0))
            .await;
        window.telegram.hold_sends(false);
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    let data = window.data();
    let note = window.saved_folder(vault).0;
    let noted = std::fs::read_to_string(&note).unwrap();
    assert!(noted.contains("\"paused\":true"));
    let going = noted.replace("\"paused\":true", "\"paused\":false");
    std::fs::write(&note, &going).unwrap();

    let summer = window.folder("Summer");
    std::fs::create_dir(summer.join("sub")).unwrap();
    std::fs::write(summer.join("a.txt"), b"aa").unwrap();
    std::fs::write(summer.join("sub").join("b.txt"), b"bbb").unwrap();
    let mine = window.root.path().join("mine.txt");
    std::fs::write(&mine, b"mine").unwrap();
    let paths = || vec![mine.clone(), summer.clone()];

    let mut live = window.telegram.again().sign_in(&data, PROFILE).await;
    live.advance().await.unwrap();
    live.drain_updates().unwrap();
    live.visit_channel(CHAT, vault.as_uuid()).await.unwrap();
    let archive = LiveVault::open(&mut live, &data).await.unwrap();
    archive.create_folder(None, "Left").await.unwrap();
    let done = (archive.upload_paths(&mut live, paths(), None).await).unwrap();
    assert!(done.complete(), "{done:?}");
    assert_eq!((done.files, done.folders), (3, 2));
    // Queued in the same second, it may come after the last of ours: then it
    // stays in the queue, and is counted there.
    let left = u64::from(window.parent(vault, "Left").is_some());
    assert_eq!((done.also_sent, done.still_queued), (left, 2 - left));
    assert!(window.parent(vault, "1.txt").is_none());

    // Taken names replace nothing, and alone they do not run the queue.
    archive.create_folder(None, "Later").await.unwrap();
    let sent = window.telegram.asked("sendMessage");
    let again = (archive.upload_paths(&mut live, paths(), None).await).unwrap();
    assert!(!again.complete());
    assert_eq!((again.files, again.folders), (0, 0));
    assert_eq!(again.skipped.len(), 2);
    assert!((again.skipped.iter()).all(|item| item["reason"] == "name_taken"));
    assert_eq!((again.also_sent, again.still_queued), (0, 3 - left));
    assert_eq!(window.telegram.asked("sendMessage"), sent);
    archive.close(&mut live).await.unwrap();
    live.close().await.unwrap();
    assert_eq!(std::fs::read_to_string(&note).unwrap(), going);

    reopened(window, async |window| {
        window.start(vault).await;
        window.saved_ended().await;
        window
            .until("the import", |window| {
                window.parent(vault, "1.txt").is_some()
            })
            .await;
    })
    .await;
}

/// Telegram has the file already: it is read once, to know its content, and
/// never uploaded.
#[tokio::test]
async fn a_document_is_copied_and_uploaded_only_if_telegram_cannot() {
    for (copies, copied) in [(Copies::Sent, 1), (Copies::Refused, 0), (Copies::Failed, 1)] {
        session(async |window| {
            let vault = window.archive().await;
            let one = window.telegram.save_file("1.txt", b"one..");
            window.telegram.copies(copies);
            let sent = window.telegram.asked("sendMessage");
            window.start_saved(vault, &[(one, "1.txt")]).await;
            window.saved_ended().await;
            window.all_uploaded(vault, 1).await;
            assert_eq!(window.telegram.asked("copy"), copied);
            // The document, when it had to be uploaded, and the event.
            let sent = window.telegram.asked("sendMessage") - sent;
            assert_eq!(sent, if copies == Copies::Sent { 2 } else { 3 });
            assert_eq!(window.telegram.sending(), 0);
            assert_eq!(window.telegram.saved(), 1);
        })
        .await;
    }
}

/// Imports four documents. How many Telegram copies by itself, and the ones
/// sent with a small picture made here.
async fn import_with_pictures(copies: Copies) -> (usize, Vec<&'static str>) {
    let mut told = None;
    session(async |window| {
        window.draws.store(true, Ordering::Release);
        window.telegram.copies(copies);
        let vault = window.archive().await;
        let telegram = &window.telegram;
        let files = [
            (telegram.save_file("new.pdf", b"one.."), "new.pdf"),
            (telegram.save_pictured("seen.pdf", b"two.."), "seen.pdf"),
            (telegram.save_file("notes.txt", b"three"), "notes.txt"),
            (telegram.save_file("damaged.pdf", b"bad.."), "damaged.pdf"),
        ];
        window.start_saved(vault, &files).await;
        window.saved_ended().await;
        window
            .until("the end of the queue", |window| {
                window.state().pending_operations == Some(0)
            })
            .await;
        for (bytes, (_, name)) in [b"one..", b"two..", b"three", b"bad.."].iter().zip(files) {
            assert!(window.node(vault, name).is_some() && telegram.received(*bytes));
        }
        // What the bar of the import counts on, before the pictures are made.
        let notes = std::fs::read(window.saved_folder(vault).0).unwrap();
        let notes: Value = serde_json::from_slice(&notes).unwrap();
        let items = notes[0]["items"].as_array().unwrap().iter();
        let copied = items.filter(|item| item["copied"] == true);
        let copied: Vec<_> = copied.map(|item| item["name"].as_str().unwrap()).collect();
        assert_eq!(copied, ["notes.txt", "seen.pdf"]);
        let drawn = |name: &&str| telegram.asked(&format!("picture of {name}")) == 1;
        let drawn = files.iter().map(|(_, name)| *name).filter(drawn).collect();
        told = Some((telegram.asked("copy"), drawn));
    })
    .await;
    told.unwrap()
}

/// Telegram cannot add a picture to a file it copies: one that has none there
/// is uploaded with its own, if that can be made.
#[tokio::test]
async fn a_document_without_a_picture_is_uploaded_to_have_one() {
    let (copied, drawn) = import_with_pictures(Copies::Sent).await;
    assert_eq!((copied, drawn), (3, vec!["new.pdf"]));
}

#[tokio::test]
async fn a_document_telegram_does_not_copy_is_uploaded_with_its_picture() {
    let (copied, drawn) = import_with_pictures(Copies::Refused).await;
    assert_eq!((copied, drawn), (0, vec!["new.pdf", "seen.pdf"]));
}

/// Confirmed after a restart: it is the same document, so it is not read back.
#[tokio::test]
async fn a_copy_confirmed_later_is_not_downloaded_again() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        window.telegram.hold_sends(true);
        window.start_saved(vault, &[(one, "1.txt")]).await;
        window
            .until("the copy", |window| window.telegram.sending() == 1)
            .await;
        told = Some((vault, one));
    })
    .await;
    let (vault, one) = told.unwrap();
    let read = window.telegram.downloads(one);
    window.telegram.hold_sends(false);
    reopened(window, async |window| {
        window.start(vault).await;
        window.saved_ended().await;
        window.all_uploaded(vault, 1).await;
        assert_eq!(window.telegram.downloads(one), read);
        assert_eq!(window.telegram.asked("copy"), 1);
    })
    .await;
}

#[tokio::test]
async fn an_import_cut_short_while_uploading_goes_on_without_doubles() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        let two = window.telegram.save_file("2.txt", b"two..");
        window.telegram.hold_sends(true);
        window
            .start_saved(vault, &[(one, "1.txt"), (two, "2.txt")])
            .await;
        window
            .until("the queue", |window| {
                window.state().pending_operations == Some(2)
            })
            .await;
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    // Closed right after the queue took them, before that was noted.
    let notes = window.saved_folder(vault).0;
    let text = std::fs::read_to_string(&notes).unwrap();
    assert_eq!(text.matches("\"queued\"").count(), 2, "{text}");
    std::fs::write(&notes, text.replace("\"queued\"", "\"waiting\"")).unwrap();
    reopened(window, async |window| {
        window.start(vault).await;
        assert_eq!(window.saved_states().await, ["uploading", "uploading"]);
        window.telegram.hold_sends(false);
        window.saved_ended().await;
        window.all_uploaded(vault, 2).await;
        assert_eq!(window.saved_copies(vault), 0);
    })
    .await;
}

#[tokio::test]
async fn cancelling_an_import_keeps_what_the_archive_has() {
    session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        window.start_saved(vault, &[(one, "1.txt")]).await;
        window.saved_ended().await;
        window.telegram.hold_downloads(true);
        let two = window.telegram.save_file("2.txt", b"two..");
        window.start_saved(vault, &[(two, "2.txt")]).await;
        window.saved_downloading().await;
        window
            .ask(Command::CancelSaved { vault_id: vault })
            .await
            .unwrap();
        window.shown("the end", |now| now.saved.is_none()).await;
        window.telegram.hold_downloads(false);
        tokio::time::sleep(READ_POLL * 3).await;
        window.all_uploaded(vault, 1).await;
        assert!(window.node(vault, "2.txt").is_none());
        assert_eq!(
            (window.saved_copies(vault), window.telegram.saved()),
            (0, 2)
        );
    })
    .await;
}

/// A page of the Saved Messages, of every kind.
fn saved_files(before: Option<i64>) -> Command {
    Command::SavedFiles {
        chat: None,
        wanted: Default::default(),
        before,
    }
}

impl Window {
    async fn read_chats(&self, on: bool) {
        self.ask(Command::ReadChats { on }).await.unwrap();
    }

    /// Every file of the group that is asked for, by message.
    async fn shared(&self, wanted: Wanted) -> Vec<(i64, bool)> {
        let (chat, mut before, mut found) = (Some(FRIENDS), None, Vec::new());
        loop {
            let list = Command::SavedFiles {
                chat,
                wanted,
                before,
            };
            let page = self.ask(list).await.unwrap();
            let files = page["files"].as_array().unwrap().iter();
            found.extend(files.map(|file| {
                let message = file["message"].as_i64().unwrap();
                (message, file["imported"] == true)
            }));
            before = page["next"].as_i64();
            if before.is_none() {
                return found;
            }
        }
    }

    async fn start_shared(&self, vault_id: VaultId, files: &[(i64, &str)]) -> Value {
        let files = files
            .iter()
            .map(|(message, name)| crate::vault::SavedChoice {
                message: *message,
                name: gramvault_domain::LogicalName::new(*name).unwrap(),
                size: 5,
            });
        let start = Command::StartSaved {
            vault_id,
            chat: Some(FRIENDS),
            parent: None,
            own: vec![gramvault_domain::LogicalName::new("Friends").unwrap()],
            auto: false,
            files: files.collect(),
        };
        self.ask(start).await.unwrap()
    }
}

#[tokio::test]
async fn the_chats_are_read_only_when_the_user_lets_it() {
    session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.share_file("1.txt", b"one..");
        let refused = Err(UserError::from(CommandError::ChatsOff));
        let list = |chat| Command::SavedFiles {
            chat: Some(chat),
            wanted: Wanted::default(),
            before: None,
        };
        let pictures = || Command::OpenSavedPictures {
            chat: Some(FRIENDS),
            messages: vec![one],
        };
        // The other switch is another thing.
        window.read_saved(true).await;
        for off in [false, true] {
            if off {
                window.read_chats(false).await;
            }
            for command in [Command::ListChats, list(FRIENDS), pictures()] {
                assert_eq!(window.ask(command).await, refused);
            }
        }
        assert_eq!(window.telegram.asked("searchChatMessages"), 0);
        window.read_chats(true).await;
        // Neither the Saved Messages nor the archive are among them.
        let chats = window.ask(Command::ListChats).await.unwrap();
        let friends = json!({"chat_id":FRIENDS,"title":"Friends","kind":"group","protected":false,
            "color":0,"photo":null});
        assert_eq!(chats["chats"], json!([friends]));
        assert!(window.ask(list(CHAT)).await.is_err());
        assert_eq!(window.shared(Wanted::default()).await, [(one, false)]);
        // What cannot be saved is not there.
        window.telegram.protect();
        assert!(window.shared(Wanted::default()).await.is_empty());
        assert_eq!(window.telegram.asked("viewMessages"), 0);
        window.read_saved(false).await;
        assert!(window.ask(Command::ListChats).await.is_ok());
        let _ = vault;
    })
    .await;
}

/// Messages have the same numbers in two chats.
#[tokio::test]
async fn files_of_a_chat_are_not_taken_for_those_of_the_saved_messages() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let mine = window.telegram.save_file("mine.txt", b"mine.");
        let theirs = window.telegram.share_file("theirs.txt", b"other");
        assert_eq!(mine, theirs);
        window.read_chats(true).await;
        window.ask(Command::ListChats).await.unwrap();
        let chosen = [(theirs, "theirs.txt")];
        assert_eq!(window.start_shared(vault, &chosen).await["added"], 1);
        window.saved_ended().await;
        window.all_uploaded(vault, 1).await;
        assert!(window.telegram.received(b"other"));
        assert!(!window.telegram.received(b"mine."));
        let folder = window.node(vault, "Friends");
        assert!(folder.is_some());
        assert_eq!(window.parent(vault, "theirs.txt"), folder);
        assert_eq!(window.shared(Wanted::default()).await, [(theirs, true)]);
        assert_eq!(window.start_shared(vault, &chosen).await["added"], 0);
        let (files, _) = window.saved_page(None).await;
        assert_eq!(files[0]["imported"], false);
        // Both at once, in one line.
        window.telegram.hold_downloads(true);
        let more = window.telegram.share_file("more.txt", b"more.");
        window.start_shared(vault, &[(more, "more.txt")]).await;
        assert_eq!(
            window.start_saved(vault, &[(mine, "mine.txt")]).await["added"],
            1
        );
        let status = window.saved_status().await;
        assert_eq!(status["items"][0]["chat"], FRIENDS);
        assert_eq!(status["items"][1]["chat"], Value::Null);
        window.saved_downloading().await;
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    // One that does not know of the chats finds only what it can read.
    let notes = std::fs::read_to_string(window.saved_folder(vault).0).unwrap();
    assert!(!notes.contains("more.txt") && !notes.contains("chat"));
    window.telegram.hold_downloads(false);
    window.telegram.forget_chats();
    reopened(window, async |window| {
        window.start(vault).await;
        window.read_saved(true).await;
        // It waits for the other switch to be told.
        tokio::time::sleep(READ_POLL * 3).await;
        assert!(window.node(vault, "more.txt").is_none());
        window.read_chats(true).await;
        window.saved_ended().await;
        window.all_uploaded(vault, 3).await;
        assert!(window.node(vault, "more.txt").is_some());
        assert!(window.node(vault, "mine.txt").is_some());
        assert_eq!(window.saved_copies(vault), 0);
        let imported = window.shared(Wanted::default()).await;
        assert!(imported.len() == 2 && imported.iter().all(|(_, imported)| *imported));
    })
    .await;
}

/// Each switch cancels only what comes from there.
#[tokio::test]
async fn turning_the_chats_off_leaves_the_saved_messages_going() {
    session(async |window| {
        let vault = window.archive().await;
        window.read_chats(true).await;
        window.ask(Command::ListChats).await.unwrap();
        window.telegram.hold_downloads(true);
        let theirs = window.telegram.share_file("theirs.txt", b"other");
        window.start_shared(vault, &[(theirs, "theirs.txt")]).await;
        window.saved_downloading().await;
        let mine = window.telegram.save_file("mine.txt", b"mine.");
        window.start_saved(vault, &[(mine, "mine.txt")]).await;
        window.read_chats(false).await;
        assert_eq!(window.saved_states().await.len(), 1);
        window.telegram.hold_downloads(false);
        window.saved_ended().await;
        window.all_uploaded(vault, 1).await;
        assert!(window.node(vault, "mine.txt").is_some());
        assert!(window.node(vault, "theirs.txt").is_none());
        assert_eq!(window.saved_copies(vault), 0);
    })
    .await;
}

#[tokio::test]
async fn the_files_of_a_chat_are_found_by_day_and_kind() {
    session(async |window| {
        window.archive().await;
        window.read_chats(true).await;
        window.ask(Command::ListChats).await.unwrap();
        let sent: Vec<i64> = (1..=12)
            .map(|n| window.telegram.share_file(&format!("{n}.txt"), b"bytes"))
            .collect();
        let of = |kinds, since, until| Wanted {
            kinds,
            since,
            until,
        };
        let messages = async |wanted| {
            let found = window.shared(wanted).await.into_iter();
            found.map(|(message, _)| message).collect::<Vec<_>>()
        };
        // Sent one a second, from the first.
        let found = messages(of(Kinds::All, Some(4), Some(9))).await;
        assert_eq!(found, sent[3..9].iter().rev().copied().collect::<Vec<_>>());
        assert_eq!(messages(of(Kinds::Documents, None, None)).await.len(), 12);
        assert!(messages(of(Kinds::Pictures, None, None)).await.is_empty());
        // Before the first message of the chat.
        assert!(messages(of(Kinds::All, None, Some(0))).await.is_empty());
        // Another list in the middle of one does not mix with it.
        let page = async |wanted, before| {
            let chat = Some(FRIENDS);
            let list = Command::SavedFiles {
                chat,
                wanted,
                before,
            };
            window.ask(list).await.unwrap()
        };
        let first = page(of(Kinds::Documents, None, None), None).await;
        let next = first["next"].as_i64();
        let other = page(of(Kinds::Pictures, None, None), next).await;
        assert_eq!(other["files"], json!([]));
    })
    .await;
}

/// Nothing is read before the user lets it, nor after they change their mind.
#[tokio::test]
async fn the_saved_messages_are_read_only_when_the_user_lets_it() {
    session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        let refused = Err(UserError::from(CommandError::SavedMessagesOff));
        let list = || saved_files(None);
        let pictures = || Command::OpenSavedPictures {
            chat: None,
            messages: vec![one],
        };
        let resume = || Command::PauseSaved {
            vault_id: vault,
            paused: false,
        };
        for told in [None, Some(false)] {
            if let Some(on) = told {
                window.read_saved(on).await;
            }
            for command in [list(), pictures(), resume()] {
                assert_eq!(window.ask(command).await, refused, "{told:?}");
            }
        }
        assert_eq!(window.telegram.asked("createPrivateChat"), 0);
        assert_eq!(window.saved_page(None).await.0.len(), 1);
        window.read_saved(false).await;
        assert_eq!(window.ask(list()).await, refused);
    })
    .await;
}

/// Wherever each file is: one in the archive stays, one being uploaded and
/// one being downloaded do not come.
#[tokio::test]
async fn turning_the_saved_messages_off_cancels_the_import() {
    session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        window.start_saved(vault, &[(one, "1.txt")]).await;
        window.saved_ended().await;
        window.telegram.hold_sends(true);
        let two = window.telegram.save_file("2.txt", b"two..");
        window.start_saved(vault, &[(two, "2.txt")]).await;
        window
            .until("the upload", |window| window.telegram.sending() == 1)
            .await;
        window.telegram.hold_downloads(true);
        let three = window.telegram.save_file("3.txt", b"three");
        window.start_saved(vault, &[(three, "3.txt")]).await;
        window.saved_downloading().await;
        window.read_saved(false).await;
        window.shown("the end", |now| now.saved.is_none()).await;
        window
            .until("the stop", |window| window.telegram.sending() == 0)
            .await;
        window.telegram.hold_downloads(false);
        window.telegram.hold_sends(false);
        // Turned on again, it does not come back.
        window.read_saved(true).await;
        tokio::time::sleep(READ_POLL * 3).await;
        window.all_uploaded(vault, 1).await;
        assert!(window.node(vault, "1.txt").is_some());
        assert!(window.node(vault, "2.txt").is_none());
        assert!(window.node(vault, "3.txt").is_none());
        assert_eq!(
            (window.saved_copies(vault), window.telegram.saved()),
            (0, 3)
        );
    })
    .await;
}

/// An import left in an archive goes on only once the window has said that it
/// may, and is cancelled when it may not.
#[tokio::test]
async fn an_import_left_behind_is_cancelled_when_the_reading_is_off() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        window.telegram.hold_downloads(true);
        window.start_saved(vault, &[(one, "1.txt")]).await;
        window.saved_downloading().await;
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    window.telegram.hold_downloads(false);
    reopened(window, async |window| {
        window.ask(Command::Start { chat_id: None }).await.unwrap();
        tokio::time::sleep(READ_POLL * 3).await;
        assert_eq!(window.saved_states().await, ["waiting"]);
        window.read_saved(false).await;
        window.shown("the end", |now| now.saved.is_none()).await;
        assert!(window.node(vault, "1.txt").is_none());
        assert_eq!(window.saved_copies(vault), 0);
    })
    .await;
}

#[tokio::test]
async fn a_file_gone_from_telegram_does_not_stop_the_others() {
    session(async |window| {
        let vault = window.archive().await;
        let one = window.telegram.save_file("1.txt", b"one..");
        let gone = window.telegram.save_file("2.txt", b"two..");
        window.telegram.unsave(gone);
        // The wait Telegram asks for is not a failure.
        window.telegram.flood("getMessage", 1);
        window
            .start_saved(vault, &[(one, "1.txt"), (gone, "2.txt")])
            .await;
        window.saved_ended().await;
        window.all_uploaded(vault, 1).await;
        let status = window.saved_status().await;
        let gone = &status["items"][0];
        assert_eq!(
            (&gone["state"], &gone["reason"]),
            (&json!("failed"), &json!("gone"))
        );
        assert_eq!(status["items"][1]["state"], "imported");
    })
    .await;
}

#[tokio::test]
async fn an_import_leaves_the_name_to_an_upload_still_in_the_queue() {
    session(async |window| {
        let vault = window.archive().await;
        window.telegram.hold_sends(true);
        let path = window.root.path().join("a.txt");
        std::fs::write(&path, b"mine").unwrap();
        let (paths, parent) = (vec![path], None);
        (window.ask(Command::ImportPaths { paths, parent }).await).unwrap();
        let one = window.telegram.save_file("a.txt", b"other");
        window.start_saved(vault, &[(one, "a.txt")]).await;
        window
            .until("the queue", |window| {
                window.state().pending_operations == Some(2)
            })
            .await;
        window.telegram.hold_sends(false);
        window.saved_ended().await;
        window.all_uploaded(vault, 2).await;
        assert!(window.node(vault, "a (2).txt").is_some());
        assert_eq!(window.saved_status().await["items"][0]["state"], "imported");
    })
    .await;
}

#[tokio::test]
async fn new_saved_messages_come_by_themselves_from_when_it_is_turned_on() {
    let mut told = None;
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        window.telegram.save_file("old.txt", b"old..");
        window.auto_saved(vault, 1).await;
        window
            .until("the first look", |window| {
                window.telegram.asked("getChatHistory") > 0 && window.auto_noted(vault).is_some()
            })
            .await;
        window.telegram.save_text();
        for name in ["1.txt", "2.txt", "3.txt"] {
            window.telegram.save_file(name, name.as_bytes());
        }
        window
            .until("the new files", |window| {
                window.auto_noted(vault) == Some(3)
            })
            .await;
        assert!(window.state().saved_new.is_some());
        assert_eq!(window.name_new(vault).await, 3);
        assert_eq!(window.auto_noted(vault), Some(0));
        window
            .until("the third", |window| {
                ["1.txt", "2.txt", "3.txt"]
                    .iter()
                    .all(|name| window.node(vault, name).is_some())
            })
            .await;
        window.shown("the end", |now| now.saved.is_none()).await;
        let folder = window.node(vault, "Saved Messages");
        assert!(folder.is_some());
        assert_eq!(window.parent(vault, "1.txt"), folder);
        assert_eq!(window.node(vault, "old.txt"), None);
        // Nothing went wrong: nothing is said. Nor does it come twice.
        assert_eq!(window.background(SAVED_IMPORT), 0);
        let node = window.node(vault, "1.txt");
        let nodes = Vec::new();
        window.ask(Command::Trash { node, nodes }).await.unwrap();
        window.telegram.save_text();
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert_eq!(window.auto_noted(vault), Some(0));
        told = Some(vault);
    })
    .await;
    let vault = told.unwrap();
    // With the app closed, and the name still missing when it closes again.
    window.telegram.save_file("4.txt", b"four.");
    let (_, window) = reopened(window, async |window| {
        window.auto_saved(vault, 1).await;
        window.ask(Command::Start { chat_id: None }).await.unwrap();
        window
            .until("the fourth", |window| window.auto_noted(vault) == Some(1))
            .await;
    })
    .await;
    reopened(window, async |window| {
        window.auto_saved(vault, 1).await;
        window.ask(Command::Start { chat_id: None }).await.unwrap();
        window
            .shown("the fourth", |now| now.saved_new.is_some())
            .await;
        // Another archive, or turned off: what waits is let go.
        window.auto_saved(VaultId::new_random(), 1).await;
        window
            .until("the end of it", |window| window.auto_noted(vault).is_none())
            .await;
        window.telegram.save_file("5.txt", b"five.");
        window.auto_saved(vault, 2).await;
        window
            .until("a new start", |window| window.auto_noted(vault) == Some(0))
            .await;
    })
    .await;
}

#[tokio::test]
async fn of_new_saved_messages_only_a_failure_is_told() {
    session(async |window| {
        let vault = window.archive().await;
        window.auto_saved(vault, 1).await;
        window
            .until("the first look", |window| {
                window.auto_noted(vault).is_some()
            })
            .await;
        // Deleted from the chat before it was downloaded.
        window.telegram.hold_downloads(true);
        let gone = window.telegram.save_file("gone.txt", b"gone.");
        window
            .until("the file", |window| window.auto_noted(vault) == Some(1))
            .await;
        // Ids are never used again.
        window.telegram.save_text();
        window.telegram.unsave(gone);
        assert_eq!(window.name_new(vault).await, 1);
        window.shown("the end", |now| now.saved.is_none()).await;
        assert_eq!(window.background(SAVED_IMPORT), 0);

        // Turned off, it is cancelled with the reading.
        let last = window.telegram.save_file("last.txt", b"last.");
        window
            .until("the last", |window| window.auto_noted(vault) == Some(1))
            .await;
        assert_eq!(window.name_new(vault).await, 1);
        window.saved_downloading().await;
        window.read_saved(false).await;
        window.shown("the end", |now| now.saved.is_none()).await;
        window
            .until("no notes", |window| window.auto_noted(vault).is_none())
            .await;
        let refused = window.ask(Command::NewSaved { vault_id: vault }).await;
        assert!(refused.is_err());
        assert_eq!(window.node(vault, "last.txt"), None);
        assert_eq!(window.telegram.downloads(last), 1);
    })
    .await;
}

/// An archive under `newer` other documents, as in a channel used for long:
/// opened again on its PC, and rebuilt on a new one.
async fn opens_under(newer: i64, only_newest: bool) {
    let (_, window) = session(async |window| {
        let vault = window.archive().await;
        window.upload(vault, "a.txt", b"hello").await;
    })
    .await;
    window.telegram.bury(newer);
    if only_newest {
        window.telegram.only_newest();
    }
    let (here, there) = (Cell::new(None), Cell::new(None));
    let (_, window) = reopened(window, async |window| {
        here.set(Some(window.ask(Command::Start { chat_id: None }).await));
    })
    .await;
    let new_pc = tempfile::tempdir().unwrap();
    session_on(window.telegram.elsewhere(), new_pc, async |window| {
        let chat_id = Some(CHAT);
        let found = window.ask(Command::Start { chat_id }).await.unwrap();
        let genesis = found["needs_adopt"]["genesis_hash"].as_str().unwrap();
        let adopt = Command::AdoptVault {
            confirm_chat_id: CHAT,
            genesis_hash: genesis.to_owned(),
        };
        window.ask(adopt).await.unwrap();
        let vault = VaultId::from_uuid(window.state().selection.unwrap().vault_id).unwrap();
        there.set(window.node(vault, "a.txt"));
    })
    .await;
    assert_eq!(here.take().unwrap().unwrap()["opened"], true);
    assert!(there.take().is_some(), "the file is in the rebuilt archive");
}

/// It stopped after 10,000 messages from a new PC and 20,000 on its own.
#[tokio::test]
async fn an_archive_opens_however_many_messages_came_after_it() {
    opens_under(20_500, false).await;
}

#[tokio::test]
async fn an_archive_is_found_also_without_the_oldest_messages_first() {
    opens_under(10_500, true).await;
}

#[tokio::test]
async fn a_channel_used_for_something_else_is_told_from_its_beginning() {
    session(async |window| {
        window.telegram.bury(10_500);
        let chat_id = Some(CHAT);
        let refused = window.ask(Command::Start { chat_id }).await;
        assert_eq!(code(refused), "channel_not_archive");
        assert_eq!(window.telegram.asked("getChatHistory"), 1);
    })
    .await;
}
