use directories::ProjectDirs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("application data directory is unavailable")]
    Unavailable,
    #[error("data directory must be absolute")]
    Relative,
    #[error("account ID must be positive")]
    InvalidAccount,
    #[error("filesystem operation failed")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub vault_root: PathBuf,
    pub config: PathBuf,
    pub catalog: PathBuf,
    pub tdlib: PathBuf,
    pub staging: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
    pub backups: PathBuf,
}

pub fn default_data_root() -> Result<PathBuf, PathError> {
    ProjectDirs::from("", "", "GramVault")
        .map(|dirs| dirs.data_local_dir().to_path_buf())
        .filter(|path| path.is_absolute())
        .ok_or(PathError::Unavailable)
}

impl AppPaths {
    pub fn for_vault(root: &Path, account_id: i64, vault_id: Uuid) -> Result<Self, PathError> {
        if !root.is_absolute() {
            return Err(PathError::Relative);
        }
        if account_id <= 0 {
            return Err(PathError::InvalidAccount);
        }
        let vault_root = root
            .join("accounts")
            .join(account_id.to_string())
            .join("vaults")
            .join(vault_id.to_string());
        Ok(Self {
            config: vault_root.join("config"),
            catalog: vault_root.join("catalog"),
            tdlib: vault_root.join("tdlib"),
            staging: vault_root.join("staging"),
            cache: vault_root.join("cache"),
            logs: vault_root.join("logs"),
            backups: vault_root.join("backups"),
            vault_root,
        })
    }

    /// The folder where earlier versions kept the copies opened with other
    /// applications; files are now opened from the downloads folder.
    pub fn retired_open_copies(&self) -> PathBuf {
        self.vault_root.join("open-copies")
    }

    /// Call only after acquiring the vault writer lock.
    pub fn create_directories(&self) -> Result<(), PathError> {
        for directory in [
            &self.config,
            &self.catalog,
            &self.tdlib,
            &self.staging,
            &self.cache,
            &self.logs,
            &self.backups,
        ] {
            std::fs::create_dir_all(directory)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_separate_and_never_derived_from_current_directory() {
        let root = tempfile::tempdir().unwrap();
        let vault = Uuid::new_v4();
        let first = AppPaths::for_vault(root.path(), 11, vault).unwrap();
        let second = AppPaths::for_vault(root.path(), 12, vault).unwrap();
        let third = AppPaths::for_vault(root.path(), 11, Uuid::new_v4()).unwrap();
        assert_ne!(first.vault_root, second.vault_root);
        assert_ne!(first.vault_root, third.vault_root);
        assert!(first.catalog.starts_with(root.path()));
        assert!(matches!(
            AppPaths::for_vault(Path::new("relative"), 11, vault),
            Err(PathError::Relative)
        ));
        assert!(matches!(
            AppPaths::for_vault(root.path(), -1, vault),
            Err(PathError::InvalidAccount)
        ));
        assert!(default_data_root().unwrap().is_absolute());
    }
}
