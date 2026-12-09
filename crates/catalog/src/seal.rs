//! The archive keys given to the catalog (#90). The events of an encrypted
//! archive are sealed when frozen and opened when replayed, with its key;
//! without the key the archive is locked: no event is frozen or applied.
//! A protocol 1 archive needs no key.
use crate::{CatalogError, queries::VaultRecord};
use gramvault_domain::{Hash256, VaultId};
use gramvault_protocol::{
    ProtocolError,
    crypto::ArchiveKey,
    limits::MAX_CONTROL_DOCUMENT_BYTES,
    wire::{Event, ValidatedEvent},
};
use std::{collections::HashMap, sync::Arc};

/// Held by the catalog worker, never written to the catalog.
#[derive(Default)]
pub(crate) struct Keys(HashMap<VaultId, Arc<ArchiveKey>>);

impl Keys {
    /// Keeps `key` for the archive of `record`, when it is its key.
    pub(crate) fn unlock(
        &mut self,
        record: &VaultRecord,
        key: Arc<ArchiveKey>,
    ) -> Result<(), CatalogError> {
        match record.recipient_sha256 {
            Some(expected) if Hash256::from(key.recipient_sha256()) == expected => {
                self.0.insert(record.vault_id, key);
                Ok(())
            }
            Some(_) => Err(CatalogError::WrongKey),
            None => Err(CatalogError::InvalidOptions),
        }
    }

    /// How the events of the archive of `record` are written and read.
    pub(crate) fn codec(&self, record: &VaultRecord) -> Result<Codec<'_>, CatalogError> {
        if !record.is_encrypted() {
            return Ok(Codec::Clear);
        }
        self.0
            .get(&record.vault_id)
            .map(|key| Codec::Sealed(key))
            .ok_or(CatalogError::Locked)
    }
}

/// Protocol 1 events in clear, or protocol 2 events sealed with the key.
#[derive(Clone, Copy)]
pub(crate) enum Codec<'a> {
    Clear,
    Sealed(&'a ArchiveKey),
}

impl Codec<'_> {
    pub(crate) fn encode(self, event: &Event) -> Result<ValidatedEvent, ProtocolError> {
        match self {
            Self::Clear => event.encode(),
            Self::Sealed(key) => event.seal(key),
        }
    }

    pub(crate) fn parse(self, bytes: &[u8]) -> Result<ValidatedEvent, ProtocolError> {
        match self {
            Self::Clear => ValidatedEvent::parse(bytes),
            Self::Sealed(key) => ValidatedEvent::open(bytes, key),
        }
    }

    /// The plaintext of an event document, to read the scope of an event of
    /// a later protocol.
    pub(crate) fn plaintext(self, bytes: &[u8]) -> Option<Vec<u8>> {
        match self {
            Self::Clear => Some(bytes.to_vec()),
            Self::Sealed(key) => key.open(bytes, MAX_CONTROL_DOCUMENT_BYTES).ok(),
        }
    }
}
