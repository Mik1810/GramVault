use crate::requests::{Error, Request, Response, result, valid_type};
use crate::updates::{Observation, ObservationKind, ObservationSink};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, mpsc, oneshot};

pub(crate) trait Transport {
    fn client_id(&self) -> i32;
    fn send(&mut self, json: &str) -> Result<(), Error>;
    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, Error>;
    fn confirmed_closed(&mut self);
}

#[derive(Clone, Debug)]
pub struct Options {
    pub command_capacity: usize,
    pub update_capacity: usize,
    pub max_pending: usize,
    pub close_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            command_capacity: 64,
            // A full queue stops the receive thread: no requests go out and no
            // answers come back. Room for the updates of a consumer busy for
            // minutes at a few dozen a second (tens of megabytes when full);
            // one queue, so that what preceded an answer can be read with it.
            update_capacity: 8192,
            max_pending: 64,
            close_timeout: Duration::from_secs(30),
        }
    }
}

struct Command {
    request: Request,
    deadline: Instant,
    reply: oneshot::Sender<Result<Response, Error>>,
}

struct Waiter {
    deadline: Instant,
    reply: oneshot::Sender<Result<Response, Error>>,
}

/// A session owns its receive thread. Dropping it requests close, never logOut.
pub struct Client {
    commands: mpsc::Sender<Command>,
    stopping: Arc<AtomicBool>,
    logout_requested: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<Result<(), Error>>>,
}

impl Client {
    pub async fn open(
        path: PathBuf,
        options: Options,
        sink: impl ObservationSink,
    ) -> Result<(Self, mpsc::Receiver<Observation>), Error> {
        Self::start(
            move || Ok(Box::new(crate::ffi::Native::open(&path)?) as Box<dyn Transport>),
            options,
            Box::new(sink),
        )
        .await
    }

    async fn start(
        factory: impl FnOnce() -> Result<Box<dyn Transport>, Error> + Send + 'static,
        options: Options,
        sink: Box<dyn ObservationSink>,
    ) -> Result<(Self, mpsc::Receiver<Observation>), Error> {
        if options.command_capacity == 0
            || options.update_capacity == 0
            || options.max_pending == 0
            || options.command_capacity > 65536
            || options.update_capacity > 65536
            || options.max_pending > 65536
            || options.close_timeout.is_zero()
            || options.close_timeout > Duration::from_secs(300)
        {
            return Err(Error::InvalidRequest);
        }
        let (commands, rx) = mpsc::channel(options.command_capacity);
        let (updates, observations) = mpsc::channel(options.update_capacity);
        let stopping = Arc::new(AtomicBool::new(false));
        let logout_requested = Arc::new(AtomicBool::new(false));
        let worker_logout = logout_requested.clone();
        let worker_stop = stopping.clone();
        let (ready, started) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("gramvault-td-receive".into())
            .spawn(move || {
                let transport = match factory() {
                    Ok(transport) => transport,
                    Err(error) => {
                        let _ = ready.send(Err(error.clone()));
                        return Err(error);
                    }
                };
                let _ = ready.send(Ok(()));
                run(
                    transport,
                    rx,
                    updates,
                    worker_stop,
                    worker_logout,
                    options,
                    sink,
                )
            })
            .map_err(|_| Error::Native)?;
        // Construct before awaiting: cancellation of open also requests safe close.
        let client = Self {
            commands,
            stopping,
            logout_requested,
            thread: Some(thread),
        };
        started.await.map_err(|_| Error::Native)??;
        Ok((client, observations))
    }

    pub async fn request(&self, request: Request, timeout: Duration) -> Result<Response, Error> {
        ask(&self.commands, &self.stopping, request, timeout).await
    }

    /// A way to ask from outside the loop that owns this client, with at most
    /// `at_once` requests under way: the limits of the queue are shared.
    pub fn requests(&self, at_once: usize) -> Requests {
        Requests {
            commands: self.commands.clone(),
            stopping: self.stopping.clone(),
            turns: Arc::new(Semaphore::new(at_once)),
        }
    }

    /// Explicit logout is distinct from close; all callers must first stop jobs.
    /// Keep draining observations until this returns, and clear secrets only
    /// after a confirmed Closed update and successful return.
    pub async fn logout(self) -> Result<(), Error> {
        self.logout_requested.store(true, Ordering::Release);
        self.shutdown().await
    }

    /// Keep draining the observation receiver concurrently until this completes.
    pub async fn shutdown(mut self) -> Result<(), Error> {
        self.stopping.store(true, Ordering::Release);
        let thread = self.thread.take().ok_or(Error::Closed)?;
        tokio::task::spawn_blocking(move || thread.join().map_err(|_| Error::Native)?)
            .await
            .map_err(|_| Error::Native)?
    }
}

async fn ask(
    commands: &mpsc::Sender<Command>,
    stopping: &AtomicBool,
    request: Request,
    timeout: Duration,
) -> Result<Response, Error> {
    if stopping.load(Ordering::Acquire) {
        return Err(Error::Closed);
    }
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or(Error::InvalidRequest)?;
    if timeout.is_zero() {
        return Err(Error::Timeout);
    }
    let (reply, response) = oneshot::channel();
    commands
        .try_send(Command {
            request,
            deadline,
            reply,
        })
        .map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => Error::Backpressure,
            mpsc::error::TrySendError::Closed(_) => Error::Closed,
        })?;
    // Closing this receiver never means the remote side cancelled an operation.
    tokio::time::timeout(timeout, response)
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Closed)?
}

/// Requests from outside the session's own loop, such as a reader that must
/// go on while the loop is busy (#117). It does not keep the session open:
/// once that closes, every request fails with `Closed`.
#[derive(Clone)]
pub struct Requests {
    commands: mpsc::Sender<Command>,
    stopping: Arc<AtomicBool>,
    turns: Arc<Semaphore>,
}

impl Requests {
    /// Waits for a turn within `timeout`, then asks. Dropping the future
    /// abandons the answer, not what TDLib was asked to do.
    pub async fn request(&self, request: Request, timeout: Duration) -> Result<Response, Error> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(Error::InvalidRequest)?;
        let _turn = tokio::time::timeout(timeout, self.turns.acquire())
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Closed)?;
        let left = deadline.saturating_duration_since(Instant::now());
        ask(&self.commands, &self.stopping, request, left).await
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
    }
}

fn run(
    mut transport: Box<dyn Transport>,
    mut commands: mpsc::Receiver<Command>,
    updates: mpsc::Sender<Observation>,
    stopping: Arc<AtomicBool>,
    logout_requested: Arc<AtomicBool>,
    options: Options,
    mut sink: Box<dyn ObservationSink>,
) -> Result<(), Error> {
    let mut pending: HashMap<u64, Waiter> = HashMap::new();
    let mut next_id = 0_u64;
    let mut sequence = 0_u64;
    let mut held_update = None;
    let mut close_deadline = None;
    let mut closed = false;
    let outcome = (|| {
        loop {
            let now = Instant::now();
            if updates.is_closed() {
                stopping.store(true, Ordering::Release);
            }
            let expired: Vec<_> = pending
                .iter()
                .filter(|(_, waiter)| waiter.deadline <= now || waiter.reply.is_closed())
                .map(|(id, _)| *id)
                .collect();
            for id in expired {
                if let Some(waiter) = pending.remove(&id) {
                    let _ = waiter.reply.send(Err(Error::Timeout));
                }
            }
            if (stopping.load(Ordering::Acquire) || commands.is_closed())
                && close_deadline.is_none()
            {
                commands.close();
                while let Ok(command) = commands.try_recv() {
                    let _ = command.reply.send(Err(Error::Closed));
                }
                transport.send(if logout_requested.load(Ordering::Acquire) {
                    r#"{"@type":"logOut"}"#
                } else {
                    r#"{"@type":"close"}"#
                })?;
                close_deadline = Some(now + options.close_timeout);
            }
            if close_deadline.is_some_and(|deadline| now >= deadline) {
                return Err(Error::CloseTimeout);
            }
            if let Some(observation) = held_update.take() {
                match updates.try_send(observation) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(observation)) => {
                        held_update = Some(observation);
                        thread::sleep(Duration::from_millis(5));
                        continue; // No receive or new requests while consumers lag.
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        // Already committed to sink. Stop session rather than continue without a consumer.
                        stopping.store(true, Ordering::Release);
                    }
                }
            }
            if closed {
                return Ok(());
            }
            if close_deadline.is_none() {
                // At most one command per turn: incoming updates cannot be starved.
                if let Ok(command) = commands.try_recv() {
                    if command.deadline <= now {
                        let _ = command.reply.send(Err(Error::Timeout));
                    } else if command.reply.is_closed() { /* abandoned before send */
                    } else if pending.len() >= options.max_pending {
                        let _ = command.reply.send(Err(Error::Backpressure));
                    } else {
                        next_id = next_id.checked_add(1).ok_or(Error::IdExhausted)?;
                        let json = command.request.with_id(next_id);
                        // Install correlation before send: even synchronous fake transports may reply immediately.
                        pending.insert(
                            next_id,
                            Waiter {
                                deadline: command.deadline,
                                reply: command.reply,
                            },
                        );
                        transport.send(&json)?;
                    }
                }
            }
            let Some(bytes) = transport.receive(Duration::from_millis(10))? else {
                continue;
            };
            sequence = sequence.checked_add(1).ok_or(Error::IdExhausted)?;
            let value: Value = match serde_json::from_slice(&bytes) {
                Ok(value) => value,
                Err(_) => {
                    let observation = Observation {
                        sequence,
                        client_id: transport.client_id(),
                        kind: ObservationKind::MalformedEnvelope,
                        payload: Value::Null,
                    };
                    sink.commit(&observation)
                        .map_err(|_| Error::ObservationNotCommitted)?;
                    held_update = Some(observation);
                    continue;
                }
            };
            let client_id = value["@client_id"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok());
            let valid = client_id == Some(transport.client_id())
                && value["@type"].as_str().is_some_and(valid_type);
            if !valid {
                let kind = match client_id {
                    Some(id) if id != transport.client_id() => ObservationKind::ForeignClient(id),
                    _ => ObservationKind::MalformedEnvelope,
                };
                let observation = Observation {
                    sequence,
                    client_id: transport.client_id(),
                    kind,
                    payload: Value::Null,
                };
                sink.commit(&observation)
                    .map_err(|_| Error::ObservationNotCommitted)?;
                held_update = Some(observation);
                continue;
            }
            if let Some(extra) = value.get("@extra") {
                if let Some(id) = extra.as_str().and_then(|v| v.parse::<u64>().ok()) {
                    if let Some(waiter) = pending.remove(&id) {
                        if waiter.deadline > Instant::now() && !waiter.reply.is_closed() {
                            if waiter.reply.send(result(value.clone())).is_ok() {
                                continue;
                            }
                        } else {
                            let _ = waiter.reply.send(Err(Error::Timeout));
                        }
                    }
                    let observation = Observation {
                        sequence,
                        client_id: transport.client_id(),
                        kind: ObservationKind::LateResponse(id),
                        payload: value,
                    };
                    sink.commit(&observation)
                        .map_err(|_| Error::ObservationNotCommitted)?;
                    held_update = Some(observation);
                    continue;
                }
                let observation = Observation {
                    sequence,
                    client_id: transport.client_id(),
                    kind: ObservationKind::MalformedEnvelope,
                    payload: Value::Null,
                };
                sink.commit(&observation)
                    .map_err(|_| Error::ObservationNotCommitted)?;
                held_update = Some(observation);
                continue;
            }
            let observation = Observation::update(sequence, transport.client_id(), value)?;
            if observation.is_closed() {
                transport.confirmed_closed();
                closed = true;
            }
            sink.commit(&observation)
                .map_err(|_| Error::ObservationNotCommitted)?;
            held_update = Some(observation);
        }
    })();
    commands.close();
    while let Ok(command) = commands.try_recv() {
        let _ = command.reply.send(Err(Error::Closed));
    }
    for (_, waiter) in pending {
        let _ = waiter.reply.send(Err(Error::Closed));
    }
    // Native Drop unloads only after confirmed_closed. Error paths keep DLL resident.
    outcome
}

#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;
