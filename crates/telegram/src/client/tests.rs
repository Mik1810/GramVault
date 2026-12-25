use super::*;
use crate::updates::{ConfirmationJournal, ConfirmationKey};
use serde_json::json;
use std::sync::{Mutex, atomic::AtomicUsize};

struct Fake {
    incoming: std::sync::mpsc::Receiver<Vec<u8>>,
    sent: mpsc::UnboundedSender<Value>,
    closing: bool,
    closed: Arc<AtomicBool>,
    receives: Arc<AtomicUsize>,
}

impl Transport for Fake {
    fn client_id(&self) -> i32 {
        7
    }
    fn send(&mut self, value: &str) -> Result<(), Error> {
        let value: Value = serde_json::from_str(value).unwrap();
        self.closing |= value["@type"] == "close" || value["@type"] == "logOut";
        self.sent.send(value).map_err(|_| Error::Native)
    }
    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, Error> {
        if self.closing {
            self.closing = false;
            return Ok(Some(json!({"@client_id":7,"@type":"updateAuthorizationState","authorization_state":{"@type":"authorizationStateClosed"}}).to_string().into_bytes()));
        }
        match self.incoming.recv_timeout(timeout) {
            Ok(bytes) => {
                self.receives.fetch_add(1, Ordering::SeqCst);
                Ok(Some(bytes))
            }
            Err(_) => Ok(None),
        }
    }
    fn confirmed_closed(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct Sink {
    committed: Arc<Mutex<Vec<u64>>>,
    fail: bool,
}
impl ObservationSink for Sink {
    fn commit(&mut self, observation: &Observation) -> Result<(), Error> {
        if self.fail {
            return Err(Error::ObservationNotCommitted);
        }
        self.committed.lock().unwrap().push(observation.sequence);
        Ok(())
    }
}

struct Harness {
    incoming: std::sync::mpsc::SyncSender<Vec<u8>>,
    sent: mpsc::UnboundedReceiver<Value>,
    sink: Sink,
    closed: Arc<AtomicBool>,
    receives: Arc<AtomicUsize>,
}

impl Harness {
    async fn start(capacity: usize, fail: bool) -> (Client, mpsc::Receiver<Observation>, Self) {
        let (incoming, rx) = std::sync::mpsc::sync_channel(64);
        let (tx, sent) = mpsc::unbounded_channel();
        let sink = Sink {
            committed: Arc::new(Mutex::new(Vec::new())),
            fail,
        };
        let closed = Arc::new(AtomicBool::new(false));
        let receives = Arc::new(AtomicUsize::new(0));
        let transport = Fake {
            incoming: rx,
            sent: tx,
            closing: false,
            closed: closed.clone(),
            receives: receives.clone(),
        };
        let options = Options {
            update_capacity: capacity,
            close_timeout: Duration::from_millis(250),
            ..Options::default()
        };
        let (client, updates) = Client::start(
            move || Ok(Box::new(transport)),
            options,
            Box::new(sink.clone()),
        )
        .await
        .unwrap();
        (
            client,
            updates,
            Self {
                incoming,
                sent,
                sink,
                closed,
                receives,
            },
        )
    }

    fn inject(&self, value: Value) {
        self.incoming.send(value.to_string().into_bytes()).unwrap();
    }

    async fn sent(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(2), self.sent.recv())
            .await
            .unwrap()
            .unwrap()
    }
}

async fn observation(updates: &mut mpsc::Receiver<Observation>) -> Observation {
    tokio::time::timeout(Duration::from_secs(2), updates.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn wait_for_backpressure(h: &Harness) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while h.receives.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
}

async fn finish(client: Client, mut updates: mpsc::Receiver<Observation>) {
    let consume = tokio::spawn(async move { while updates.recv().await.is_some() {} });
    client.shutdown().await.unwrap();
    consume.await.unwrap();
}

fn get_version() -> Request {
    Request::new(json!({"@type":"getOption","name":"version"})).unwrap()
}

#[tokio::test]
async fn concurrent_responses_are_correlated_and_foreign_clients_cannot_resolve_waiters() {
    let (client, mut updates, mut h) = Harness::start(8, false).await;
    let client = Arc::new(client);
    let a = {
        let client = client.clone();
        tokio::spawn(async move { client.request(get_version(), Duration::from_secs(2)).await })
    };
    let b = {
        let client = client.clone();
        tokio::spawn(async move { client.request(get_version(), Duration::from_secs(2)).await })
    };
    let first = h.sent().await;
    let second = h.sent().await;
    assert_ne!(first["@extra"], second["@extra"]);
    h.inject(json!({"@client_id":99,"@type":"optionValueString","value":"wrong","@extra":first["@extra"]}));
    assert_eq!(
        observation(&mut updates).await.kind,
        ObservationKind::ForeignClient(99)
    );
    assert!(!a.is_finished());
    assert!(!b.is_finished());
    // Resolve in reverse order. No f64 conversion, even above the JS integer range.
    for request in [second, first] {
        h.inject(json!({"@client_id":7,"@type":"optionValueString","value":"9223372036854775807","@extra":request["@extra"]}));
    }
    for task in [a, b] {
        assert_eq!(
            task.await.unwrap().unwrap().payload()["value"],
            "9223372036854775807"
        );
    }
    finish(Arc::try_unwrap(client).ok().unwrap(), updates).await;
    assert!(h.closed.load(Ordering::SeqCst));
    assert_eq!(h.sent().await["@type"], "close");
}

#[tokio::test]
async fn timeout_removes_waiter_and_late_response_is_committed() {
    let (client, mut updates, mut h) = Harness::start(8, false).await;
    let client = Arc::new(client);
    let task = {
        let client = client.clone();
        tokio::spawn(async move {
            client
                .request(get_version(), Duration::from_millis(100))
                .await
        })
    };
    let sent = h.sent().await;
    assert_eq!(task.await.unwrap().unwrap_err(), Error::Timeout);
    h.inject(json!({"@client_id":7,"@type":"ok","@extra":sent["@extra"]}));
    let event = observation(&mut updates).await;
    assert!(matches!(event.kind, ObservationKind::LateResponse(_)));
    assert!(h.sink.committed.lock().unwrap().contains(&event.sequence));
    finish(Arc::try_unwrap(client).ok().unwrap(), updates).await;
}

#[tokio::test]
async fn saturated_updates_apply_backpressure_without_reordering_or_dropping() {
    let (client, mut updates, h) = Harness::start(1, false).await;
    for n in 1..=5 {
        h.inject(json!({"@client_id":7,"@type":"updateFile","file":{"id":n}}));
    }
    wait_for_backpressure(&h).await;
    // One enqueued and one held, no third native receive until capacity returns.
    assert_eq!(h.receives.load(Ordering::SeqCst), 2);
    for n in 1..=5 {
        let update = observation(&mut updates).await;
        assert_eq!(update.sequence, n);
        assert_eq!(update.payload()["file"]["id"], n);
        assert!(h.sink.committed.lock().unwrap().contains(&n));
    }
    finish(client, updates).await;
}

#[tokio::test]
async fn malformed_unknown_and_uncorrelated_responses_do_not_deadlock() {
    let (client, mut updates, h) = Harness::start(8, false).await;
    h.incoming.send(b"{secret malformed".to_vec()).unwrap();
    h.inject(json!({"@client_id":7,"@type":"futureUpdate","new_field":"secret"}));
    h.inject(json!({"@client_id":7,"@type":"ok","@extra":{"invalid":1}}));
    assert_eq!(
        observation(&mut updates).await.kind,
        ObservationKind::MalformedEnvelope
    );
    let future = observation(&mut updates).await;
    assert_eq!(future.kind, ObservationKind::Update("futureUpdate".into()));
    assert!(!format!("{future:?}").contains("secret"));
    assert_eq!(
        observation(&mut updates).await.kind,
        ObservationKind::MalformedEnvelope
    );
    finish(client, updates).await;
}

#[tokio::test]
async fn failed_commit_never_notifies_ui_and_stops_session() {
    let (client, mut updates, h) = Harness::start(8, true).await;
    h.inject(json!({"@client_id":7,"@type":"updateFile"}));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), updates.recv())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        client.shutdown().await.unwrap_err(),
        Error::ObservationNotCommitted
    );
    assert!(h.sink.committed.lock().unwrap().is_empty());
    assert!(!h.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn close_has_deadline_when_consumer_does_not_drain() {
    let (client, _updates, h) = Harness::start(1, false).await;
    for _ in 0..3 {
        h.inject(json!({"@client_id":7,"@type":"updateFile"}));
    }
    wait_for_backpressure(&h).await;
    assert_eq!(client.shutdown().await.unwrap_err(), Error::CloseTimeout);
    assert!(!h.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn losing_the_consumer_stops_new_network_work_and_closes() {
    let (client, updates, mut h) = Harness::start(1, false).await;
    drop(updates);
    let close = h.sent().await;
    assert_eq!(close["@type"], "close");
    assert_eq!(
        client
            .request(get_version(), Duration::from_secs(1))
            .await
            .unwrap_err(),
        Error::Closed
    );
    client.shutdown().await.unwrap();
    assert!(h.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn logout_is_explicit_and_waits_for_closed_instead_of_using_close() {
    let (client, mut updates, mut h) = Harness::start(8, false).await;
    let consume = tokio::spawn(async move {
        let mut closed = false;
        while let Some(update) = updates.recv().await {
            closed |= update.is_closed();
        }
        closed
    });
    client.logout().await.unwrap();
    assert_eq!(h.sent().await["@type"], "logOut");
    assert!(consume.await.unwrap());
    assert!(h.closed.load(Ordering::SeqCst));
}

#[test]
fn early_confirmation_can_be_found_by_operation_or_marker_and_overflow_is_explicit() {
    let mut journal = ConfirmationJournal::new(1, Duration::from_secs(10)).unwrap();
    let key = ConfirmationKey {
        chat_id: -100,
        message_id: 88,
        operation_id: Some("operation".into()),
        marker: Some("marker".into()),
    };
    let event =
        || Observation::update(1, 7, json!({"@type":"updateMessageSendSucceeded"})).unwrap();
    journal.remember(key.clone(), event()).unwrap();
    assert_eq!(
        journal.remember(key.clone(), event()).unwrap_err(),
        Error::JournalFull
    );
    let mut lookup = key.clone();
    lookup.message_id = 0;
    assert!(journal.take(&lookup).is_some());
    journal.remember(key.clone(), event()).unwrap();
    lookup.operation_id = None;
    assert!(journal.take(&lookup).is_some());
    journal.remember(key.clone(), event()).unwrap();
    assert_eq!(
        journal.expired(Instant::now() + Duration::from_secs(11)),
        vec![key]
    );
}

/// A consumer busy elsewhere (the driver hashing or uploading) must not stop
/// requests from going out and being answered: with the production queue, more
/// updates than a busy spell brings are kept, all of them and in order.
#[tokio::test]
async fn requests_are_answered_while_updates_wait_to_be_read() {
    const WAITING: u64 = 4000;
    let capacity = Options::default().update_capacity;
    let (client, mut updates, mut h) = Harness::start(capacity, false).await;
    let incoming = h.incoming.clone();
    let feed = tokio::task::spawn_blocking(move || {
        for n in 1..=WAITING {
            let update = json!({"@client_id":7,"@type":"updateFile","file":{"id":n}});
            // The fake holds 64: it stays full if the client stops receiving.
            let mut line = update.to_string().into_bytes();
            let mut tries = 0;
            while let Err(std::sync::mpsc::TrySendError::Full(back)) = incoming.try_send(line) {
                line = back;
                tries += 1;
                assert!(tries < 400, "the client stopped receiving at update {n}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    feed.await.unwrap();
    let client = Arc::new(client);
    let task = {
        let client = client.clone();
        tokio::spawn(async move { client.request(get_version(), Duration::from_secs(3)).await })
    };
    let sent = tokio::time::timeout(Duration::from_secs(3), h.sent.recv())
        .await
        .expect("the request never went out")
        .unwrap();
    h.inject(json!({"@client_id":7,"@type":"ok","@extra":sent["@extra"]}));
    task.await.unwrap().unwrap();
    // Every update before the answer is already there to be read.
    assert_eq!(updates.len() as u64, WAITING);
    for n in 1..=WAITING {
        assert_eq!(observation(&mut updates).await.sequence, n);
    }
    finish(Arc::try_unwrap(client).ok().unwrap(), updates).await;
}

/// A reader's requests go through while the owner does nothing, no more than
/// its share at once, and end with the session instead of keeping it open.
#[tokio::test]
async fn separate_requests_are_limited_and_end_with_the_session() {
    let (client, updates, mut h) = Harness::start(8, false).await;
    let requests = client.requests(1);
    let ask = |requests: Requests| {
        tokio::spawn(async move {
            requests
                .request(get_version(), Duration::from_secs(3))
                .await
        })
    };
    let first = ask(requests.clone());
    let sent = h.sent().await;
    let second = ask(requests.clone());
    // One at a time: the second is not sent before the first is answered.
    let early = tokio::time::timeout(Duration::from_millis(100), h.sent.recv()).await;
    assert!(early.is_err());
    h.inject(json!({"@client_id":7,"@type":"ok","@extra":sent["@extra"]}));
    first.await.unwrap().unwrap();
    let sent = h.sent().await;
    h.inject(json!({"@client_id":7,"@type":"ok","@extra":sent["@extra"]}));
    second.await.unwrap().unwrap();
    finish(client, updates).await;
    assert!(h.closed.load(Ordering::SeqCst));
    assert_eq!(ask(requests).await.unwrap().unwrap_err(), Error::Closed);
}
