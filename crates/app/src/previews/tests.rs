use super::*;
use gramvault_protocol::scalars::{ChatId, MessageId};
use gramvault_telegram::requests::Error;
use uuid::Uuid;

const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];

fn picture(jpeg: &[u8], width: u32) -> Picture {
    Picture {
        jpeg: jpeg.to_vec(),
        width,
        height: 10,
    }
}

fn on() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(true))
}

fn maker(made: Picture) -> PictureMaker {
    PictureMaker::new(Arc::new(move |_| Some(made.clone())), on())
}

#[test]
fn photos_films_and_pdfs_are_told_by_the_extension() {
    for name in ["a.JPG", "b.webp", "c.tar.png", "d.mp4", "e.MKV", "f.Pdf"] {
        assert!(has_picture(Path::new(name)), "{name}");
    }
    for name in ["a.docx", "jpg", ".jpg", "b.mp3", "c.svg", "d.ts", "e"] {
        assert!(!has_picture(Path::new(name)), "{name}");
    }
}

#[tokio::test]
async fn a_picture_is_made_only_when_on_and_sound() {
    let good = picture(JPEG, 320);
    let on = maker(good.clone());
    assert_eq!(on.clone().picture("a.jpg".into()).await, Some(good.clone()));
    assert_eq!(on.clone().picture("a.docx".into()).await, None);
    on.on.store(false, Ordering::Release);
    assert_eq!(on.picture("a.jpg".into()).await, None);
    // Turned off while it was being made: it stays out all the same.
    let flag = self::on();
    let off = flag.clone();
    let late = PictureMaker::new(
        Arc::new(move |_| {
            off.store(false, Ordering::Release);
            Some(good.clone())
        }),
        flag,
    );
    assert_eq!(late.picture("a.jpg".into()).await, None);
    // Nothing without a maker.
    assert_eq!(PictureMaker::default().picture("a.jpg".into()).await, None);
    for bad in [
        picture(b"text", 10),
        picture(JPEG, 321),
        picture(JPEG, 0),
        picture(&[JPEG, &[0; MAX_SENT]].concat(), 10),
    ] {
        assert_eq!(maker(bad).picture("a.jpg".into()).await, None);
    }
}

#[test]
fn only_a_small_file_is_uploaded_for_its_picture() {
    let maker = maker(picture(JPEG, 10));
    let worth = |maker: &PictureMaker, name: &str, size| maker.worth_an_upload(name.as_ref(), size);
    assert!(worth(&maker, "a.pdf", 1) && worth(&maker, "a.pdf", 20_000_000));
    assert!(!worth(&maker, "a.pdf", 20_000_001));
    assert!(!worth(&maker, "a.txt", 1));
    assert!(!worth(&PictureMaker::default(), "a.pdf", 1));
    maker.on.store(false, Ordering::Release);
    assert!(!worth(&maker, "a.pdf", 1));
}

#[tokio::test]
async fn a_decoder_that_is_stuck_or_fails_does_not_hold_uploads() {
    let (release, stuck) = std::sync::mpsc::channel::<()>();
    let stuck = Mutex::new(stuck);
    let maker = PictureMaker::new(
        Arc::new(move |_| {
            let _ = stuck.lock().unwrap().recv();
            Some(picture(JPEG, 10))
        }),
        on(),
    );
    let limit = Duration::from_millis(50);
    assert_eq!(maker.clone().within(limit, "a.jpg".into()).await, None);
    // Its thread is still there: the next files do not wait at all.
    let next = maker.clone().picture("b.jpg".into());
    let waited = tokio::time::timeout(MAKE_LIMIT / 2, next).await;
    assert_eq!(waited, Ok(None));
    drop(release);
    while maker.busy.load(Ordering::Acquire) {
        std::thread::yield_now();
    }

    let failing = PictureMaker::new(Arc::new(|_| panic!("damaged")), on());
    assert_eq!(failing.clone().picture("a.jpg".into()).await, None);
    while failing.busy.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
}

fn asked() -> Asked {
    Asked {
        version: VersionId::from_uuid(Uuid::from_u128(0x3f2b_8a52_6c1e_4d7a_9b11_0c2d_5e6f_7a81))
            .unwrap(),
        document: RemoteLocator {
            chat_id: ChatId::new(-100).unwrap(),
            message_id: MessageId::new(5).unwrap(),
        },
        bytes: 900,
    }
}

fn message() -> Value {
    json!({"@type":"message","id":5,"chat_id":-100,"content":{"@type":"messageDocument","document":{
        "document":{"size":900},
        "minithumbnail":{"data":"/9j/4AA="},
        "thumbnail":{"format":{"@type":"thumbnailFormatJpeg"},"file":{"id":31,"expected_size":24148}}}}})
}

#[test]
fn only_the_document_asked_for_gives_its_picture() {
    let whole = found(&message(), &asked()).unwrap();
    assert_eq!((whole.file, whole.small.as_deref()), (31, Some("/9j/4AA=")));
    let refused = |path: &str, value: Value| {
        let mut message = message();
        *message.pointer_mut(path).unwrap() = value;
        assert_eq!(found(&message, &asked()), None, "{path}");
    };
    refused("/id", json!(6));
    refused("/chat_id", json!(-101));
    refused("/content/@type", json!("messageText"));
    refused("/content/document/document/size", json!(901));
    refused("/content/document/thumbnail", Value::Null);
    refused("/content/document/thumbnail/file/id", json!(0));
    refused(
        "/content/document/thumbnail/file/expected_size",
        json!(MAX_READ + 1),
    );
    assert_eq!(found(&Value::Null, &asked()), None);
    // A strange blurred copy is left out, never handed to the window.
    let mut odd = message();
    odd["content"]["document"]["minithumbnail"]["data"] = json!("\"><img");
    assert_eq!(found(&odd, &asked()).unwrap().small, None);
}

/// TDLib with one picture: `paths` are what each download answers.
#[derive(Clone, Default)]
struct Fake {
    paths: Arc<Mutex<Vec<Option<PathBuf>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Source for Fake {
    async fn ask(&self, request: Value) -> Result<Value, Error> {
        let kind = request["@type"].as_str().unwrap().to_owned();
        self.asked.lock().unwrap().push(kind.clone());
        if kind == "getMessages" {
            return Ok(json!({"messages":[message()]}));
        }
        if kind != "downloadFile" {
            return Ok(json!({"@type":"ok"}));
        }
        match self.paths.lock().unwrap().remove(0) {
            Some(path) => Ok(json!({"local":{"path":path}})),
            None => Err(Error::Timeout),
        }
    }
}

#[tokio::test]
async fn a_picture_is_read_once_and_leaves_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir
        .path()
        .join("session")
        .canonicalize()
        .unwrap_or_else(|_| {
            std::fs::create_dir(dir.path().join("session")).unwrap();
            dir.path().join("session").canonicalize().unwrap()
        });
    let copy = root.join("1.jpg");
    let outside = dir.path().join("staged.jpg");
    std::fs::write(&copy, JPEG).unwrap();
    std::fs::write(&outside, JPEG).unwrap();

    // The first answer names the staged picture, which is not TDLib's own.
    let fake = Fake::default();
    *fake.paths.lock().unwrap() = vec![Some(outside.clone()), Some(copy.clone())];
    assert_eq!(fetch(&fake, 31, &root).await.as_deref(), Some(JPEG));
    assert!(!copy.exists() && outside.exists());
    assert_eq!(
        *fake.asked.lock().unwrap(),
        ["downloadFile", "deleteFile", "downloadFile", "deleteFile"]
    );

    // Never read from elsewhere, and nothing but a JPEG is given.
    *fake.paths.lock().unwrap() = vec![Some(outside.clone()), Some(outside.clone())];
    assert_eq!(fetch(&fake, 31, &root).await, None);
    std::fs::write(&copy, b"<svg>").unwrap();
    *fake.paths.lock().unwrap() = vec![Some(copy.clone())];
    assert_eq!(fetch(&fake, 31, &root).await, None);
    assert!(!copy.exists());

    // One that does not arrive is no longer asked for.
    fake.asked.lock().unwrap().clear();
    *fake.paths.lock().unwrap() = vec![None];
    assert_eq!(fetch(&fake, 31, &root).await, None);
    assert_eq!(
        *fake.asked.lock().unwrap(),
        ["downloadFile", "cancelDownloadFile", "deleteFile"]
    );
}

#[tokio::test]
async fn the_window_takes_each_picture_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let copy = root.join("1.jpg");
    std::fs::write(&copy, JPEG).unwrap();
    let fake = Fake::default();
    *fake.paths.lock().unwrap() = vec![Some(copy)];
    let pictures = Pictures::default();
    let version = asked().version;
    let (turn, send) = pictures.begin();
    let listed = pictures
        .look(
            turn,
            fake.clone(),
            -100,
            vec![5],
            |messages| all_found(messages, &[asked()]),
            &root,
            true,
        )
        .await;
    assert!(send.send(listed.unwrap()).is_ok());
    assert_eq!(
        pictures.listed().await,
        Some(json!([{"version":version,"small":"/9j/4AA="}]))
    );
    assert_eq!(pictures.listed().await, None);
    assert_eq!(pictures.take(version).await.as_deref(), Some(JPEG));
    assert_eq!(pictures.take(version).await, None);

    // What is not taken before the next answer is not even downloaded.
    fake.asked.lock().unwrap().clear();
    let (turn, _send) = pictures.begin();
    let found = || vec![found(&message(), &asked()).unwrap()];
    assert!(
        pictures
            .offer(turn, Arc::new(fake.clone()), found(), &root)
            .is_some()
    );
    let (_, dropped) = pictures.begin();
    tokio::task::yield_now().await;
    assert_eq!(pictures.take(version).await, None);
    assert!(fake.asked.lock().unwrap().is_empty());

    // An answer overtaken by another question changes nothing, and one that
    // never comes is not an empty list.
    assert!(
        pictures
            .offer(turn, Arc::new(fake), found(), &root)
            .is_none()
    );
    drop(dropped);
    assert_eq!(pictures.listed().await, None);
}

#[tokio::test]
async fn the_photo_of_a_channel_is_taken_by_its_chat() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let copy = root.join("photo.jpg");
    std::fs::write(&copy, JPEG).unwrap();
    let fake = Fake::default();
    *fake.paths.lock().unwrap() = vec![Some(copy.clone())];
    let pictures = Pictures::<i64>::default();
    let (turn, _) = pictures.begin();
    let found = photos(&[-10, -20], |chat| (chat == -20).then_some(31));
    assert_eq!(found.len(), 1);
    pictures.offer(turn, Arc::new(fake), found, &root);
    assert_eq!(pictures.take(-10).await, None);
    assert_eq!(pictures.take(-20).await.as_deref(), Some(JPEG));
    assert!(!copy.exists());
}

#[test]
fn the_saved_messages_are_known_by_the_message() {
    let film = |id: i64, chat: i64, size: u64| {
        json!({"@type":"message","id":id,"chat_id":chat,"date":1,"content":{"@type":"messageVideo","video":{
            "video":{"id":7,"size":900},"minithumbnail":{"data":"/9j/4AA="},
            "thumbnail":{"format":{"@type":"thumbnailFormatJpeg"},"file":{"id":8,"expected_size":size}}}}})
    };
    let messages = [
        film(1, 42, 900),
        film(2, 43, 900),
        film(3, 42, MAX_READ + 1),
        Value::Null,
    ];
    let found = saved_found(&messages, 42);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].version, found[0].file), (1, 8));
    assert_eq!(found[0].small.as_deref(), Some("/9j/4AA="));
}

#[tokio::test]
async fn a_file_of_this_pc_shows_its_picture_and_a_stuck_one_only_waits() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, b"content").unwrap();
        path
    };
    let (good, text, stuck) = (file("a.jpg"), file("b.txt"), file("stuck.jpg"));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let pictures = LocalPictures::new(Arc::new(move |path: &Path| {
        if path.ends_with("stuck.jpg") {
            let _ = held.lock().unwrap().recv();
        }
        Some(picture(JPEG, 10))
    }));
    assert_eq!(pictures.picture(good.clone()).await.as_deref(), Some(JPEG));
    assert_eq!(pictures.picture(text).await, None);
    assert_eq!(pictures.picture(dir.path().join("gone.jpg")).await, None);
    assert_eq!(pictures.picture(dir.path().to_owned()).await, None);
    // One that never ends leaves the other turn to the rest.
    let limit = Duration::from_millis(50);
    assert_eq!(pictures.within(limit, stuck).await, None);
    assert_eq!(pictures.turns.available_permits(), LOCAL_AT_ONCE - 1);
    assert_eq!(pictures.picture(good).await.as_deref(), Some(JPEG));
    drop(release);
    let bad = LocalPictures::new(Arc::new(|_| Some(picture(b"<svg>", 10))));
    assert_eq!(bad.picture(file("c.jpg")).await, None);
}
