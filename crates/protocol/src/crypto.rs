//! Encryption of protocol v2 documents (#90, docs/PROTOCOL_V2.md): age
//! files to the archive's post-quantum identity, and the key document that
//! wraps that identity with the user's passphrase.
//!
//! Only age does cryptography here; nothing is combined by hand. Opening a
//! document that is not for this archive, or is damaged, is
//! [`ProtocolError::Sealed`]: invalid, never "a newer version".
use crate::scalars::{Timestamp, WireId};
use crate::wire::{Bootstrap, check_size, decode, encode_json};
use crate::{Hash256, ProtocolError, limits, sha256, strict};
pub use age::secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::{fmt, iter};

/// `encryption.format` of a v2 bootstrap.
pub const FORMAT: &str = "age-v1";
/// `encryption.recipient_type`: ML-KEM-768 + X25519, age's post-quantum
/// default. X25519 alone ("legacy" in age 0.13) is never used.
pub const RECIPIENT_TYPE: &str = "mlkem768x25519";
/// More than age adds to a control document of at most 16 MiB: 16 bytes
/// per 64 KiB chunk (4 KiB) plus the header (under 2 KiB with one
/// post-quantum recipient).
pub const SEAL_OVERHEAD: u64 = 64 * 1024;
/// `key_version` of the key document's plaintext.
pub const KEY_VERSION: u64 = 1;
const MAX_KEY_DOCUMENT_BYTES: u64 = 4 * 1024;
/// Limit for a password-wrapped key document as stored on the channel.
pub const MAX_SEALED_KEY_BYTES: u64 = MAX_KEY_DOCUMENT_BYTES + SEAL_OVERHEAD;

fn sealed(reason: &'static str) -> ProtocolError {
    ProtocolError::Sealed { reason }
}

/// The archive's identity, from which its recipient is derived. Its text
/// form is the recovery key; it is never written to the channel in clear.
pub struct ArchiveKey {
    identity: age::pq::Identity,
    recipient: age::pq::Recipient,
}

impl fmt::Debug for ArchiveKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ArchiveKey(recipient sha256 {})",
            self.recipient_sha256()
        )
    }
}

impl ArchiveKey {
    /// A new random identity, for a new encrypted archive.
    pub fn generate() -> Self {
        let identity = age::pq::Identity::generate();
        let recipient = identity.to_public();
        Self {
            identity,
            recipient,
        }
    }

    /// The identity from its recovery key, `AGE-SECRET-KEY-PQ-1…`.
    pub fn from_recovery_key(text: &str) -> Result<Self, ProtocolError> {
        let identity: age::pq::Identity =
            text.trim()
                .parse()
                .map_err(|_| ProtocolError::InvalidField {
                    field: "recovery_key",
                    reason: "not an age post-quantum identity",
                })?;
        let recipient = identity.to_public();
        Ok(Self {
            identity,
            recipient,
        })
    }

    /// The recovery key, shown once when the archive is created (D2).
    pub fn recovery_key(&self) -> SecretString {
        self.identity.to_string()
    }

    /// The public recipient, `age1pq1…`: long (about 2 KB) and not secret.
    pub fn recipient(&self) -> String {
        self.recipient.to_string()
    }

    /// The fingerprint a v2 bootstrap publishes, to check that a recovery
    /// key or a key document belongs to the archive.
    pub fn recipient_sha256(&self) -> Hash256 {
        sha256(self.recipient().as_bytes())
    }

    /// True when this is the key of the encrypted archive of `bootstrap`.
    pub fn belongs_to(&self, bootstrap: &Bootstrap) -> bool {
        bootstrap
            .encryption
            .as_ref()
            .is_some_and(|encryption| encryption.recipient_sha256 == self.recipient_sha256())
    }

    /// Encrypts a whole control document in memory.
    pub fn seal(&self, plaintext: &[u8]) -> Vec<u8> {
        let mut sealed = Vec::with_capacity(plaintext.len() + 4096);
        let mut writer = self
            .seal_stream(&mut sealed)
            .expect("writing to memory cannot fail");
        writer
            .write_all(plaintext)
            .expect("writing to memory cannot fail");
        writer.finish().expect("writing to memory cannot fail");
        sealed
    }

    /// Encrypts a stream (a data document or a part of it): write the
    /// plaintext, then call `finish` on the returned writer.
    pub fn seal_stream<W: Write>(
        &self,
        output: W,
    ) -> std::io::Result<age::stream::StreamWriter<W>> {
        age::Encryptor::with_recipients(iter::once(&self.recipient as &dyn age::Recipient))
            .expect("one post-quantum recipient is always accepted")
            .wrap_output(output)
    }

    /// Decrypts a stream. Every 64 KiB chunk is authenticated as it is
    /// read: a damaged or truncated file fails while reading.
    pub fn open_stream<R: Read>(
        &self,
        input: R,
    ) -> Result<age::stream::StreamReader<R>, ProtocolError> {
        let decryptor = age::Decryptor::new(input).map_err(|_| sealed("not an age file"))?;
        decryptor
            .decrypt(iter::once(&self.identity as &dyn age::Identity))
            .map_err(|_| sealed("not encrypted for this archive"))
    }

    /// Decrypts a whole control document whose plaintext is at most `limit`
    /// bytes.
    pub fn open(&self, sealed: &[u8], limit: u64) -> Result<Vec<u8>, ProtocolError> {
        check_size(sealed, limit.saturating_add(SEAL_OVERHEAD))?;
        let mut reader = self.open_stream(sealed)?;
        read_bounded(&mut reader, limit)
    }
}

fn read_bounded(reader: &mut impl Read, limit: u64) -> Result<Vec<u8>, ProtocolError> {
    let mut plain = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut plain)
        .map_err(|_| sealed("damaged or truncated"))?;
    let actual = plain.len() as u64;
    if actual > limit {
        return Err(ProtocolError::TooLarge { limit, actual });
    }
    Ok(plain)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyDocumentJson {
    key_version: u64,
    vault_id: WireId,
    key_id: WireId,
    created_at: Timestamp,
    identity: String,
}

/// The archive's identity wrapped with the user's passphrase (D2): the
/// document `GV2 KEY vault=… key=…`, found on a new PC (D3).
#[derive(Debug)]
pub struct KeyDocument {
    pub vault_id: WireId,
    pub key_id: WireId,
    pub created_at: Timestamp,
    pub key: ArchiveKey,
}

impl KeyDocument {
    /// The document bytes, encrypted with the passphrase (age scrypt).
    pub fn seal(&self, passphrase: SecretString) -> Vec<u8> {
        let plain = encode_json(&KeyDocumentJson {
            key_version: KEY_VERSION,
            vault_id: self.vault_id,
            key_id: self.key_id,
            created_at: self.created_at.clone(),
            identity: self.key.recovery_key().expose_secret().to_owned(),
        });
        let mut sealed = Vec::new();
        let mut writer = age::Encryptor::with_user_passphrase(passphrase)
            .wrap_output(&mut sealed)
            .expect("writing to memory cannot fail");
        writer
            .write_all(&plain)
            .expect("writing to memory cannot fail");
        writer.finish().expect("writing to memory cannot fail");
        sealed
    }

    /// Opens a key document with the passphrase and checks that it belongs
    /// to the archive of `bootstrap` and is the document `key_id` named by
    /// its caption. age bounds the scrypt work factor it accepts, so a
    /// hostile document cannot stall the reader.
    pub fn open(
        sealed_bytes: &[u8],
        passphrase: SecretString,
        bootstrap: &Bootstrap,
        key_id: WireId,
    ) -> Result<Self, ProtocolError> {
        check_size(sealed_bytes, MAX_SEALED_KEY_BYTES)?;
        let decryptor = age::Decryptor::new(sealed_bytes).map_err(|_| sealed("not an age file"))?;
        let identity = age::scrypt::Identity::new(passphrase);
        let mut reader = decryptor
            .decrypt(iter::once(&identity as &dyn age::Identity))
            .map_err(|_| sealed("wrong passphrase, or not a key document"))?;
        let plain = read_bounded(&mut reader, MAX_KEY_DOCUMENT_BYTES)?;
        let json: KeyDocumentJson = decode(strict::parse(&plain, &limits::CONTROL_JSON)?)?;
        if json.key_version != KEY_VERSION {
            return Err(ProtocolError::InvalidField {
                field: "key_version",
                reason: "must be 1",
            });
        }
        if bootstrap.encryption.is_none() {
            return Err(ProtocolError::ContextMismatch {
                what: "the archive is not encrypted",
            });
        }
        if json.vault_id != bootstrap.vault_id || json.key_id != key_id {
            return Err(ProtocolError::ContextMismatch {
                what: "key document of another archive or caption",
            });
        }
        let key = ArchiveKey::from_recovery_key(&json.identity)?;
        if !key.belongs_to(bootstrap) {
            return Err(ProtocolError::ContextMismatch {
                what: "key of another archive",
            });
        }
        Ok(Self {
            vault_id: json.vault_id,
            key_id: json.key_id,
            created_at: json.created_at,
            key,
        })
    }
}
