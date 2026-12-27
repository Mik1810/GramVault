//! A scripted TDLib, for the tests of the crates that use this one. Behind the
//! `testing` feature, which only their dev-dependencies turn on.
use super::*;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

const CLIENT: i32 = 1;

/// What TDLib is about to say, in order. Tests push updates of their own.
#[derive(Clone, Default)]
pub struct Wire(Arc<(Mutex<VecDeque<Value>>, Condvar)>);

impl Wire {
    pub fn push(&self, mut value: Value) {
        value["@client_id"] = CLIENT.into();
        self.0.0.lock().unwrap().push_back(value);
        self.0.1.notify_one();
    }
}

struct Scripted<F> {
    wire: Wire,
    answer: F,
}

impl<F: FnMut(Value) -> Vec<Value>> Transport for Scripted<F> {
    fn client_id(&self) -> i32 {
        CLIENT
    }

    fn send(&mut self, json: &str) -> Result<(), Error> {
        let mut request: Value = serde_json::from_str(json).map_err(|_| Error::InvalidRequest)?;
        let extra = request
            .as_object_mut()
            .and_then(|request| request.remove("@extra"));
        let mut said = (self.answer)(request).into_iter();
        // `close` and `logOut` carry no id: all they cause are updates.
        if let Some(extra) = extra
            && let Some(mut response) = said.next()
        {
            response["@extra"] = extra;
            self.wire.push(response);
        }
        said.for_each(|update| self.wire.push(update));
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, Error> {
        let (queue, arrived) = &*self.wire.0;
        let (mut queue, _) = arrived
            .wait_timeout_while(queue.lock().unwrap(), timeout, |queue| queue.is_empty())
            .unwrap();
        Ok(queue
            .pop_front()
            .map(|value| value.to_string().into_bytes()))
    }

    fn confirmed_closed(&mut self) {}
}

/// `answer` gets each request and gives the response, then the updates that
/// follow it; nothing at all leaves the request without an answer.
pub async fn open(
    wire: Wire,
    answer: impl FnMut(Value) -> Vec<Value> + Send + 'static,
    sink: impl ObservationSink,
) -> Result<(Client, mpsc::Receiver<Observation>), Error> {
    Client::start(
        move || Ok(Box::new(Scripted { wire, answer }) as Box<dyn Transport>),
        Options::default(),
        Box::new(sink),
    )
    .await
}
