use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub data_directory: Option<PathBuf>,
    pub staging_budget_bytes: u64,
    /// Read and ignored: GramVault keeps no copies of its own since
    /// 11 December 2026, so a file written for an earlier version still loads.
    #[serde(rename = "verified_cache_budget_bytes", skip_serializing)]
    pub(crate) retired_cache_budget_bytes: Option<u64>,
    pub tdlib_cache_budget_bytes: u64,
    pub min_free_disk_bytes: u64,
    pub max_uploads: u8,
    pub max_downloads: u8,
    pub page_size: u16,
    pub log_level: LogLevel,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            data_directory: None,
            staging_budget_bytes: 10 * GIB,
            retired_cache_budget_bytes: None,
            tdlib_cache_budget_bytes: 2 * GIB,
            min_free_disk_bytes: GIB,
            max_uploads: 2,
            max_downloads: 2,
            page_size: 200,
            log_level: LogLevel::Info,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("configuration is unreadable or invalid")]
    Invalid,
    #[error("data directory must be absolute")]
    RelativeDirectory,
    #[error("disk budgets must be positive and their sum must not overflow")]
    Budget,
    #[error("upload and download concurrency must be between 1 and 8")]
    Concurrency,
    #[error("page size must be between 1 and 1000")]
    PageSize,
}

impl AppConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self
            .data_directory
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(ConfigError::RelativeDirectory);
        }
        let budgets = [
            self.staging_budget_bytes,
            self.tdlib_cache_budget_bytes,
            self.min_free_disk_bytes,
        ];
        if budgets.contains(&0)
            || budgets
                .into_iter()
                .try_fold(0_u64, u64::checked_add)
                .is_none()
        {
            return Err(ConfigError::Budget);
        }
        if !(1..=8).contains(&self.max_uploads) || !(1..=8).contains(&self.max_downloads) {
            return Err(ConfigError::Concurrency);
        }
        if !(1..=1000).contains(&self.page_size) {
            return Err(ConfigError::PageSize);
        }
        Ok(())
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, ConfigError> {
        if bytes.len() > 64 * 1024 {
            return Err(ConfigError::Invalid);
        }
        let config: Self = serde_json::from_slice(bytes).map_err(|_| ConfigError::Invalid)?;
        config.validate()?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_input_and_overflow_are_rejected_without_being_echoed() {
        for input in [
            r#"{"max_uploads":0}"#,
            r#"{"max_downloads":9}"#,
            r#"{"page_size":1001}"#,
            r#"{"staging_budget_bytes":-1}"#,
            r#"{"data_directory":"relative"}"#,
            r#"{"api_hash":"should-not-be-config"}"#,
        ] {
            assert!(AppConfig::from_json(input.as_bytes()).is_err());
        }
        let config = AppConfig {
            staging_budget_bytes: u64::MAX,
            ..AppConfig::default()
        };
        assert_eq!(config.validate(), Err(ConfigError::Budget));
        assert!(AppConfig::from_json(b"{}").is_ok());
        assert!(AppConfig::from_json(br#"{"verified_cache_budget_bytes":5368709120}"#).is_ok());
    }
}
