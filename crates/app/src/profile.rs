//! A pre-auth profile has a stable ID; account identity is bound only after getMe.
use crate::session::{Selection, Session};
use gramvault_platform::lock::WriterLock;
use gramvault_platform::secrets::{DatabaseKey, SecretError, SystemSecrets};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("profile root must be absolute and profile ID nonzero")]
    InvalidPath,
    #[error("profile configuration is invalid or unreadable")]
    InvalidConfiguration,
    #[error("profile is already open or its lock cannot be acquired")]
    Lock,
    #[error("account identity does not match this profile")]
    AccountMismatch,
    #[error("profile secret is unavailable or corrupt")]
    Secret,
    #[error("no system keyring is available to protect the session")]
    Keyring,
    #[error("profile update could not be saved")]
    Write,
    #[error("logout has not been confirmed closed")]
    LogoutNotConfirmed,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredProfile {
    account_id: Option<i64>,
    selection: Option<Selection>,
}

struct ProfileStorage {
    data_root: PathBuf,
    root: PathBuf,
    stored: StoredProfile,
    _writer: WriterLock,
}

impl ProfileStorage {
    fn key_path(&self) -> Result<PathBuf, ProfileError> {
        let path = self.root.join("database-key.protected");
        if !path.exists()
            && std::fs::read_dir(self.root.join("database"))
                .map_err(|_| ProfileError::Secret)?
                .next()
                .is_some()
        {
            return Err(ProfileError::Secret);
        }
        Ok(path)
    }
    fn open(data_root: &Path, profile_id: Uuid) -> Result<Self, ProfileError> {
        if !data_root.is_absolute() || profile_id.is_nil() {
            return Err(ProfileError::InvalidPath);
        }
        let root = data_root.join("sessions").join(profile_id.to_string());
        // The lock is acquired before reading configuration or creating a TDLib DB.
        let writer = WriterLock::acquire(&root).map_err(|_| ProfileError::Lock)?;
        let stored = match std::fs::File::open(root.join("profile.json")) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(65537)
                    .read_to_end(&mut bytes)
                    .map_err(|_| ProfileError::InvalidConfiguration)?;
                if bytes.len() > 65536 {
                    return Err(ProfileError::InvalidConfiguration);
                }
                serde_json::from_slice::<StoredProfile>(&bytes)
                    .map_err(|_| ProfileError::InvalidConfiguration)?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoredProfile::default(),
            Err(_) => return Err(ProfileError::InvalidConfiguration),
        };
        if stored.account_id.is_some_and(|id| id <= 0)
            || stored.selection.is_some_and(|selection| {
                Some(selection.account_id) != stored.account_id
                    || selection.chat_id >= 0
                    || selection.vault_id.is_nil()
            })
        {
            return Err(ProfileError::InvalidConfiguration);
        }
        for name in ["database", "files"] {
            std::fs::create_dir_all(root.join(name)).map_err(|_| ProfileError::Write)?;
        }
        Ok(Self {
            data_root: data_root.to_path_buf(),
            root,
            stored,
            _writer: writer,
        })
    }

    /// The archive keys kept on this PC for the bound account (#90, D3).
    fn forget_archive_keys(&self) -> Result<(), ProfileError> {
        match self.stored.account_id {
            Some(account) => crate::archive_key::forget_account(&self.data_root, account)
                .map_err(|_| ProfileError::Secret),
            None => Ok(()),
        }
    }

    fn save(&mut self, stored: StoredProfile) -> Result<(), ProfileError> {
        let bytes = serde_json::to_vec(&stored).map_err(|_| ProfileError::Write)?;
        let mut file =
            tempfile::NamedTempFile::new_in(&self.root).map_err(|_| ProfileError::Write)?;
        file.write_all(&bytes).map_err(|_| ProfileError::Write)?;
        file.as_file().sync_all().map_err(|_| ProfileError::Write)?;
        file.persist(self.root.join("profile.json"))
            .map_err(|_| ProfileError::Write)?;
        self.stored = stored;
        Ok(())
    }

    fn bind_account(&mut self, account_id: i64) -> Result<(), ProfileError> {
        if account_id <= 0 || self.stored.account_id.is_some_and(|id| id != account_id) {
            return Err(ProfileError::AccountMismatch);
        }
        self.save(StoredProfile {
            account_id: Some(account_id),
            selection: self.stored.selection,
        })
    }

    fn save_selection(&mut self, selection: Selection) -> Result<(), ProfileError> {
        if self.stored.account_id != Some(selection.account_id)
            || selection.chat_id >= 0
            || selection.vault_id.is_nil()
        {
            return Err(ProfileError::AccountMismatch);
        }
        self.save(StoredProfile {
            account_id: self.stored.account_id,
            selection: Some(selection),
        })
    }
}

pub struct ProfileRuntime {
    storage: ProfileStorage,
    key: Option<DatabaseKey>,
}

impl ProfileRuntime {
    /// DPAPI on Windows, the system keyring on Linux; never an unprotected key.
    pub fn open(data_root: &Path, profile_id: Uuid) -> Result<Self, ProfileError> {
        let storage = ProfileStorage::open(data_root, profile_id)?;
        let key =
            SystemSecrets::load_or_create(&storage.key_path()?).map_err(|error| match error {
                SecretError::Unsupported => ProfileError::Keyring,
                _ => ProfileError::Secret,
            })?;
        Ok(Self {
            storage,
            key: Some(key),
        })
    }

    /// Without a key: a scripted TDLib has no database to open.
    #[cfg(test)]
    pub(crate) fn without_key(data_root: &Path, profile_id: Uuid) -> Result<Self, ProfileError> {
        Ok(Self {
            storage: ProfileStorage::open(data_root, profile_id)?,
            key: None,
        })
    }

    pub fn database_directory(&self) -> PathBuf {
        self.storage.root.join("database")
    }
    pub fn session_directory(&self) -> PathBuf {
        self.storage.root.clone()
    }
    pub fn files_directory(&self) -> PathBuf {
        self.storage.root.join("files")
    }
    pub fn database_key(&self) -> Result<&[u8; 32], ProfileError> {
        self.key
            .as_ref()
            .map(DatabaseKey::expose)
            .ok_or(ProfileError::Secret)
    }
    pub fn expected_account_id(&self) -> Option<i64> {
        self.storage.stored.account_id
    }
    pub fn saved_selection(&self) -> Option<Selection> {
        self.storage.stored.selection
    }
    pub fn bind_account(&mut self, account_id: i64) -> Result<(), ProfileError> {
        self.storage.bind_account(account_id)
    }
    pub fn save_selection(&mut self, selection: Selection) -> Result<(), ProfileError> {
        self.storage.save_selection(selection)
    }

    pub fn confirmed_logout(&mut self, session: &Session) -> Result<(), ProfileError> {
        if !session.logout_confirmed() {
            return Err(ProfileError::LogoutNotConfirmed);
        }
        // Encrypted archives ask for their password again after leaving
        // Telegram (#90, D3). Their keys go first: they come back from the
        // channel with the password, and a failure here changes nothing else.
        self.storage.forget_archive_keys()?;
        // Save the reset first. A failure must not silently discard the old key.
        self.storage.save(StoredProfile::default())?;
        SystemSecrets::remove_after_logout(&self.storage.root.join("database-key.protected"))
            .map_err(|_| ProfileError::Secret)?;
        self.key = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_and_selection_survive_restart_without_restoring_authority() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let selection = Selection {
            account_id: 42,
            chat_id: -100123,
            vault_id: Uuid::new_v4(),
        };
        let mut profile = ProfileStorage::open(root.path(), id).unwrap();
        assert!(ProfileStorage::open(root.path(), id).is_err());
        profile.bind_account(42).unwrap();
        profile.save_selection(selection).unwrap();
        assert!(profile.bind_account(99).is_err());
        drop(profile);
        let profile = ProfileStorage::open(root.path(), id).unwrap();
        assert_eq!(profile.stored.account_id, Some(42));
        assert_eq!(profile.stored.selection, Some(selection));
        assert!(
            Session::new(profile.stored.account_id)
                .unwrap()
                .destination()
                .is_err()
        );
    }
    #[test]
    fn malformed_or_cross_account_selection_is_rejected_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let profile = ProfileStorage::open(root.path(), id).unwrap();
        let path = profile.root.join("profile.json");
        drop(profile);
        let malformed = br#"{"account_id":42,"selection":{"account_id":99,"chat_id":-1,"vault_id":"12345678-1234-4234-8234-123456789abc"}}"#;
        std::fs::write(&path, malformed).unwrap();
        assert!(ProfileStorage::open(root.path(), id).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), malformed);
        assert!(ProfileStorage::open(Path::new("relative"), id).is_err());
    }
    #[test]
    fn logout_forgets_the_archive_keys_of_the_bound_account() {
        let root = tempfile::tempdir().unwrap();
        let mut profile = ProfileStorage::open(root.path(), Uuid::new_v4()).unwrap();
        let paths = gramvault_platform::paths::AppPaths::for_vault(root.path(), 42, Uuid::new_v4())
            .unwrap();
        std::fs::create_dir_all(&paths.config).unwrap();
        let key = crate::archive_key::path(&paths);
        std::fs::write(&key, b"protected").unwrap();
        // Before an account is bound there is nothing of its own to forget.
        profile.forget_archive_keys().unwrap();
        assert!(key.exists());
        profile.bind_account(42).unwrap();
        profile.forget_archive_keys().unwrap();
        assert!(!key.exists());
    }
    #[test]
    fn missing_key_for_an_existing_database_is_not_silently_regenerated() {
        let root = tempfile::tempdir().unwrap();
        let profile = ProfileStorage::open(root.path(), Uuid::new_v4()).unwrap();
        assert!(profile.key_path().is_ok());
        std::fs::write(
            profile.root.join("database").join("td.binlog"),
            b"existing encrypted DB",
        )
        .unwrap();
        assert!(matches!(profile.key_path(), Err(ProfileError::Secret)));
    }
    #[cfg(windows)]
    #[test]
    fn native_profile_roundtrip_keeps_database_key_stable() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let profile = ProfileRuntime::open(root.path(), id).unwrap();
        let old = *profile.database_key().unwrap();
        drop(profile);
        let profile = ProfileRuntime::open(root.path(), id).unwrap();
        assert!(profile.database_key().unwrap() == &old);
        assert!(profile.database_directory().is_absolute());
    }
}
