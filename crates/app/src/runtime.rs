use crate::config::{AppConfig, ConfigError};
use crate::transfers::{Stager, StagingError, UploadError, UploadService};
use gramvault_catalog::{Catalog, CatalogError, CatalogHandle, CatalogOptions};
use gramvault_domain::VaultId;
use gramvault_platform::lock::{LockError, WriterLock};
use gramvault_platform::paths::{AppPaths, PathError, default_data_root};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Paths(#[from] PathError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
}

pub struct AppRuntime {
    pub paths: AppPaths,
    config: AppConfig,
    catalog: Catalog,
    vault_id: Uuid,
    stager: Mutex<Option<Stager>>,
}

impl AppRuntime {
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn catalog(&self) -> CatalogHandle {
        self.catalog.handle()
    }

    /// All services from this writer share the staging quota and file gate.
    pub fn uploads(&self, upload_limit: u64) -> Result<UploadService, UploadError> {
        let vault = VaultId::from_uuid(self.vault_id).map_err(CatalogError::from)?;
        let mut staging = self.stager.lock().map_err(|_| StagingError::Io)?;
        if staging.is_none() {
            *staging = Some(Stager::new(
                self.paths.staging.clone(),
                self.config.staging_budget_bytes,
                self.config.min_free_disk_bytes,
                i64::MAX as u64,
            )?);
        }
        let stager = staging
            .as_ref()
            .ok_or(StagingError::Io)?
            .limited_to(upload_limit)?;
        Ok(UploadService::new(self.catalog(), vault, stager))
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
        let mut catalog_options =
            CatalogOptions::new(paths.catalog.join("catalog.sqlite3"), paths.backups.clone());
        catalog_options.min_free_disk_bytes = config.min_free_disk_bytes;
        let catalog = Catalog::open_with_guard(catalog_options, writer)?;
        crate::logging::record("startup", None, None, true);
        Ok(Self {
            paths,
            config,
            catalog,
            vault_id,
            stager: Mutex::new(None),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_locks_before_catalog_open_and_releases_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let config = AppConfig {
            data_directory: Some(dir.path().to_owned()),
            ..AppConfig::default()
        };
        let id = Uuid::new_v4();
        let paths = AppPaths::for_vault(dir.path(), 1, id).unwrap();
        let guard = WriterLock::acquire(&paths.vault_root).unwrap();
        assert!(matches!(
            AppRuntime::open(config.clone(), 1, id),
            Err(StartupError::Lock(LockError::AlreadyRunning))
        ));
        assert!(!paths.catalog.join("catalog.sqlite3").exists());
        drop(guard);
        let runtime = AppRuntime::open(config.clone(), 1, id).unwrap();
        let handle = runtime.catalog();
        assert!(paths.catalog.join("catalog.sqlite3").exists());
        assert!(matches!(
            AppRuntime::open(config.clone(), 1, id),
            Err(StartupError::Lock(LockError::AlreadyRunning))
        ));
        drop(runtime);
        drop(handle);
        drop(AppRuntime::open(config, 1, id).unwrap());
    }

    #[test]
    fn catalog_startup_failure_releases_runtime_lock_without_overwriting_database() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let paths = AppPaths::for_vault(dir.path(), 1, id).unwrap();
        paths.create_directories().unwrap();
        let db = paths.catalog.join("catalog.sqlite3");
        std::fs::write(&db, b"foreign data").unwrap();
        let config = AppConfig {
            data_directory: Some(dir.path().to_owned()),
            ..AppConfig::default()
        };
        assert!(matches!(
            AppRuntime::open(config, 1, id),
            Err(StartupError::Catalog(_))
        ));
        assert_eq!(std::fs::read(db).unwrap(), b"foreign data");
        assert!(WriterLock::acquire(&paths.vault_root).is_ok());
    }
}
