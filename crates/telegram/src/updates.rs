use crate::requests::{Error, valid_type};
use serde_json::Value;
use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

/// Both known and future update payloads retain their place in receive order.
pub struct Observation {
    pub sequence: u64,
    pub client_id: i32,
    pub kind: ObservationKind,
    pub(crate) payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservationKind {
    Update(String),
    LateResponse(u64),
    MalformedEnvelope,
    ForeignClient(i32),
}

impl fmt::Debug for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observation")
            .field("sequence", &self.sequence)
            .field("client_id", &self.client_id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Observation {
    pub fn payload(&self) -> &Value {
        &self.payload
    }

    pub fn is_closed(&self) -> bool {
        self.payload["@type"] == "updateAuthorizationState"
            && self.payload["authorization_state"]["@type"] == "authorizationStateClosed"
    }

    pub(crate) fn update(sequence: u64, client_id: i32, payload: Value) -> Result<Self, Error> {
        let name = payload["@type"]
            .as_str()
            .filter(|v| valid_type(v))
            .ok_or(Error::InvalidEnvelope)?;
        Ok(Self {
            sequence,
            client_id,
            kind: ObservationKind::Update(name.into()),
            payload,
        })
    }
}

/// Called synchronously, in receive order, before any consumer notification.
/// Production implementations must commit important updates to the catalog here.
/// Returning an error stops the dispatcher; it must never acknowledge a failed commit.
pub trait ObservationSink: Send + 'static {
    fn commit(&mut self, observation: &Observation) -> Result<(), Error>;
}

impl<T: ObservationSink + ?Sized> ObservationSink for Box<T> {
    fn commit(&mut self, observation: &Observation) -> Result<(), Error> {
        (**self).commit(observation)
    }
}

/// Correlation metadata is supplied by the protocol layer, not guessed from text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationKey {
    pub chat_id: i64,
    pub message_id: i64,
    pub operation_id: Option<String>,
    pub marker: Option<String>,
}

/// Bounded early-confirmation journal. Expiry/overflow require reconciliation;
/// entries are never silently evicted. Durable truth remains in ObservationSink.
pub struct ConfirmationJournal {
    limit: usize,
    ttl: Duration,
    entries: VecDeque<(Instant, ConfirmationKey, Observation)>,
}

impl ConfirmationJournal {
    pub fn new(limit: usize, ttl: Duration) -> Result<Self, Error> {
        if limit == 0 || ttl.is_zero() {
            return Err(Error::InvalidRequest);
        }
        Ok(Self {
            limit,
            ttl,
            entries: VecDeque::new(),
        })
    }

    pub fn remember(
        &mut self,
        key: ConfirmationKey,
        observation: Observation,
    ) -> Result<(), Error> {
        if key.chat_id == 0
            || key.operation_id.as_ref().is_some_and(|id| id.is_empty())
            || key.marker.as_ref().is_some_and(|marker| marker.is_empty())
            || (key.message_id == 0 && key.operation_id.is_none() && key.marker.is_none())
        {
            return Err(Error::InvalidRequest);
        }
        if self.entries.len() >= self.limit {
            return Err(Error::JournalFull);
        }
        self.entries.push_back((Instant::now(), key, observation));
        Ok(())
    }

    pub fn take(&mut self, key: &ConfirmationKey) -> Option<Observation> {
        let index = self.entries.iter().position(|(_, candidate, _)| {
            candidate.chat_id == key.chat_id
                && ((key.message_id != 0 && candidate.message_id == key.message_id)
                    || key
                        .operation_id
                        .as_ref()
                        .is_some_and(|id| candidate.operation_id.as_ref() == Some(id))
                    || key
                        .marker
                        .as_ref()
                        .is_some_and(|marker| candidate.marker.as_ref() == Some(marker)))
        })?;
        self.entries
            .remove(index)
            .map(|(_, _, observation)| observation)
    }

    /// Caller must reconcile returned keys against durable observations/history.
    pub fn expired(&mut self, now: Instant) -> Vec<ConfirmationKey> {
        let mut keys = Vec::new();
        while self
            .entries
            .front()
            .is_some_and(|(time, _, _)| now.saturating_duration_since(*time) >= self.ttl)
        {
            if let Some((_, key, _)) = self.entries.pop_front() {
                keys.push(key);
            }
        }
        keys
    }
}
