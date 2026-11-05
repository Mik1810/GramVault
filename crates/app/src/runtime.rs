use crate::config::{AppConfig, ConfigError};
use gramvault_platform::lock::{LockError, WriterLock};
use gramvault_platform::paths::{AppPaths, PathError, default_data_root};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Paths(#[from] PathError),
    #[error(transparent)]
    Lock(#[from] LockError),
}

pub struct AppRuntime {
    pub paths: AppPaths,
    config: AppConfig,
    _writer: WriterLock,
}

impl AppRuntime {
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn open(config: AppConfig, account_id: i64, vault_id: Uuid) -> Result<Self, StartupError> {
        config.validate()?;
        let root = config
            .data_directory
            .clone()
            .map(Ok)
            .unwrap_or_else(default_data_root)?;
        let paths = AppPaths::for_vault(&root, account_id, vault_id)?;
        let writer = WriterLock::acquire(&paths.vault_root)?;
        // No catalog/database writes can happen before the writer guard is held.
        paths.create_directories()?;
        crate::logging::record("startup", None, None, true);
        Ok(Self {
            paths,
            config,
            _writer: writer,
        })
    }
}
