//! The archive key of an encrypted archive kept on this PC (#90, D3): the
//! password is asked only on a new PC or after leaving Telegram. The key is
//! saved like the session, protected with DPAPI on Windows or the system
//! keyring on Linux, in the archive's `config` folder; never in clear.
//!
//! The saved key names its archive and is checked against the recipient
//! fingerprint of the archive's bootstrap: a copy that is damaged, saved by
//! another user or PC, or for another archive is not used, and the app asks
//! for the password (or the recovery key) again; saving replaces it.
use gramvault_domain::VaultId;
use gramvault_platform::paths::AppPaths;
use gramvault_platform::secrets::{ProtectedFile, SecretError, Zeroizing};
use gramvault_protocol::Hash256;
use gramvault_protocol::crypto::{ArchiveKey, ExposeSecret};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The file, in the archive's `config` folder.
pub const FILE: &str = "archive-key.protected";
/// `key_version` of the saved plaintext.
const KEY_VERSION: u64 = 1;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocalKeyError {
    /// No DPAPI or system keyring: the key cannot be kept on this PC, and
    /// the password is asked at every start.
    #[error("no system keyring is available to keep the archive key")]
    Keyring,
    /// Damaged, protected by another user or PC, or for another archive.
    #[error("the archive key saved on this PC cannot be used")]
    Unusable,
    #[error("the archive key on this PC could not be saved or removed")]
    Io,
}

impl From<SecretError> for LocalKeyError {
    fn from(error: SecretError) -> Self {
        match error {
            SecretError::Unsupported => Self::Keyring,
            SecretError::Protection => Self::Unusable,
            SecretError::RelativePath | SecretError::Io | SecretError::Random => Self::Io,
        }
    }
}

pub fn path(paths: &AppPaths) -> PathBuf {
    paths.config.join(FILE)
}

/// Keeps `key` for the archive `vault` on this PC, replacing any earlier
/// copy. Call it only with a key checked against the archive's bootstrap.
pub fn save(paths: &AppPaths, vault: VaultId, key: &ArchiveKey) -> Result<(), LocalKeyError> {
    ProtectedFile::store(&path(paths), encode(vault, key).as_bytes())?;
    Ok(())
}

/// The key kept for `vault`, if any, when its recipient has the fingerprint
/// `recipient_sha256` of the archive's bootstrap.
pub fn load(
    paths: &AppPaths,
    vault: VaultId,
    recipient_sha256: Hash256,
) -> Result<Option<ArchiveKey>, LocalKeyError> {
    let Some(plain) = ProtectedFile::read(&path(paths))? else {
        return Ok(None);
    };
    decode(&plain, vault, recipient_sha256).map(Some)
}

/// Removes the key kept for one archive.
pub fn forget(paths: &AppPaths) -> Result<(), LocalKeyError> {
    ProtectedFile::remove(&path(paths))?;
    Ok(())
}

/// Removes the keys kept for every archive of `account` on this PC: after
/// leaving Telegram the password is asked again (D3). Nothing else in the
/// archives' folders is touched.
pub fn forget_account(data_root: &Path, account_id: i64) -> Result<(), LocalKeyError> {
    let vaults = data_root
        .join("accounts")
        .join(account_id.to_string())
        .join("vaults");
    let entries = match std::fs::read_dir(&vaults) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(LocalKeyError::Io),
    };
    for entry in entries {
        let name = entry.map_err(|_| LocalKeyError::Io)?.file_name();
        let Some(vault) = name.to_str().and_then(|name| Uuid::try_parse(name).ok()) else {
            continue;
        };
        let paths =
            AppPaths::for_vault(data_root, account_id, vault).map_err(|_| LocalKeyError::Io)?;
        forget(&paths)?;
    }
    Ok(())
}

/// The plaintext that is protected: `{"key_version":1,"vault_id","identity"}`,
/// `identity` being the recovery key.
fn encode(vault: VaultId, key: &ArchiveKey) -> Zeroizing<String> {
    let identity = key.recovery_key();
    Zeroizing::new(format!(
        r#"{{"key_version":{KEY_VERSION},"vault_id":"{vault}","identity":"{}"}}"#,
        identity.expose_secret()
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    key_version: u64,
    vault_id: VaultId,
    identity: String,
}

fn decode(
    plain: &[u8],
    vault: VaultId,
    recipient_sha256: Hash256,
) -> Result<ArchiveKey, LocalKeyError> {
    let mut saved: Saved = serde_json::from_slice(plain).map_err(|_| LocalKeyError::Unusable)?;
    let identity = Zeroizing::new(std::mem::take(&mut saved.identity));
    if saved.key_version != KEY_VERSION || saved.vault_id != vault {
        return Err(LocalKeyError::Unusable);
    }
    let key = ArchiveKey::from_recovery_key(&identity).map_err(|_| LocalKeyError::Unusable)?;
    if key.recipient_sha256() != recipient_sha256 {
        return Err(LocalKeyError::Unusable);
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_plaintext_names_its_archive_and_key() {
        let key = ArchiveKey::generate();
        let vault = VaultId::new_random();
        let plain = encode(vault, &key);
        let opened = decode(plain.as_bytes(), vault, key.recipient_sha256()).unwrap();
        assert_eq!(
            opened.recovery_key().expose_secret(),
            key.recovery_key().expose_secret()
        );
        // Another archive, another key, another version or a damaged copy
        // are not used.
        assert_eq!(
            decode(
                plain.as_bytes(),
                VaultId::new_random(),
                key.recipient_sha256()
            )
            .unwrap_err(),
            LocalKeyError::Unusable
        );
        assert_eq!(
            decode(
                plain.as_bytes(),
                vault,
                ArchiveKey::generate().recipient_sha256()
            )
            .unwrap_err(),
            LocalKeyError::Unusable
        );
        let newer = plain.replace(r#""key_version":1"#, r#""key_version":2"#);
        assert_eq!(
            decode(newer.as_bytes(), vault, key.recipient_sha256()).unwrap_err(),
            LocalKeyError::Unusable
        );
        assert_eq!(
            decode(b"{}", vault, key.recipient_sha256()).unwrap_err(),
            LocalKeyError::Unusable
        );
    }

    #[test]
    fn leaving_telegram_forgets_only_the_keys_of_that_account() {
        let root = tempfile::tempdir().unwrap();
        let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
        let mine = |vault| AppPaths::for_vault(root.path(), 42, vault).unwrap();
        let other = AppPaths::for_vault(root.path(), 7, one).unwrap();
        for paths in [mine(one), mine(two), other.clone()] {
            std::fs::create_dir_all(&paths.config).unwrap();
            std::fs::write(path(&paths), b"protected").unwrap();
            std::fs::write(paths.config.join("settings.json"), b"{}").unwrap();
        }
        // A vault without a saved key, and a stray entry, are fine.
        std::fs::create_dir_all(mine(Uuid::new_v4()).vault_root).unwrap();
        std::fs::write(
            root.path().join("accounts/42/vaults/notes.txt"),
            b"not a vault",
        )
        .unwrap();
        forget_account(root.path(), 42).unwrap();
        forget_account(root.path(), 42).unwrap();
        for paths in [mine(one), mine(two)] {
            assert!(!path(&paths).exists());
            assert!(paths.config.join("settings.json").exists());
        }
        assert!(path(&other).exists());
        // An account that never had archives here.
        forget_account(root.path(), 99).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_key_saved_on_windows_comes_back_only_for_its_archive() {
        let root = tempfile::tempdir().unwrap();
        let vault = VaultId::new_random();
        let paths = AppPaths::for_vault(root.path(), 42, vault.as_uuid()).unwrap();
        let key = ArchiveKey::generate();
        assert!(matches!(
            load(&paths, vault, key.recipient_sha256()),
            Ok(None)
        ));
        save(&paths, vault, &key).unwrap();
        let secret = key.recovery_key().expose_secret().to_owned();
        let on_disk = std::fs::read(path(&paths)).unwrap();
        assert!(!on_disk.windows(10).any(|w| w == &secret.as_bytes()[..10]));
        let loaded = load(&paths, vault, key.recipient_sha256())
            .unwrap()
            .unwrap();
        assert_eq!(loaded.recovery_key().expose_secret(), secret);
        // Kept for another archive, it is not used.
        assert!(matches!(
            load(&paths, VaultId::new_random(), key.recipient_sha256()),
            Err(LocalKeyError::Unusable)
        ));
        std::fs::write(path(&paths), b"damaged").unwrap();
        assert!(matches!(
            load(&paths, vault, key.recipient_sha256()),
            Err(LocalKeyError::Unusable)
        ));
        forget(&paths).unwrap();
        assert!(matches!(
            load(&paths, vault, key.recipient_sha256()),
            Ok(None)
        ));
    }
}
