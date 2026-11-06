use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

const MAX_ENV_BYTES: u64 = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum CredentialError {
    AbsolutePathRequired,
    Unreadable,
    TooLarge,
    Syntax,
    DuplicateField,
    MissingOrInvalidId,
    MissingOrInvalidHash,
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never forward dotenv parser errors: they can include the source line and secret value.
        let message = match self {
            Self::AbsolutePathRequired => "an absolute env-file path is required",
            Self::Unreadable => "the env file could not be read",
            Self::TooLarge => "the env file exceeds 64 KiB",
            Self::Syntax => "the env file contains invalid dotenv syntax",
            Self::DuplicateField => "a Telegram credential field is defined more than once",
            Self::MissingOrInvalidId => "TELEGRAM_API_ID must be a positive 32-bit integer",
            Self::MissingOrInvalidHash => {
                "TELEGRAM_API_HASH must contain 32 hexadecimal characters"
            }
        };
        f.write_str(message)
    }
}

impl std::error::Error for CredentialError {}

pub struct Credentials {
    api_id: i32,
    api_hash: String,
}

impl Credentials {
    pub fn api_id(&self) -> i32 {
        self.api_id
    }
    pub fn api_hash(&self) -> &str {
        &self.api_hash
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.api_hash.zeroize();
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials { api_id: [REDACTED], api_hash: [REDACTED] }")
    }
}

fn parse(text: &str) -> Result<Credentials, CredentialError> {
    let mut id = None;
    let mut hash = None;
    for entry in dotenvy::Iter::new(Cursor::new(text)) {
        let (key, value) = entry.map_err(|_| CredentialError::Syntax)?;
        let slot = match key.as_str() {
            "TELEGRAM_API_ID" => &mut id,
            "TELEGRAM_API_HASH" => &mut hash,
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return Err(CredentialError::DuplicateField);
        }
    }
    let api_id = id
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|value| *value > 0)
        .ok_or(CredentialError::MissingOrInvalidId)?;
    let api_hash = hash
        .filter(|value| value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or(CredentialError::MissingOrInvalidHash)?;
    Ok(Credentials { api_id, api_hash })
}

pub fn read_file(path: &Path) -> Result<Credentials, CredentialError> {
    if !path.is_absolute() {
        return Err(CredentialError::AbsolutePathRequired);
    }
    let file = File::open(path).map_err(|_| CredentialError::Unreadable)?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_ENV_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CredentialError::Unreadable)?;
    if bytes.len() as u64 > MAX_ENV_BYTES {
        return Err(CredentialError::TooLarge);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| CredentialError::Syntax)?;
    parse(text)
}

pub fn validate_file(path: &Path) -> Result<(), CredentialError> {
    read_file(path).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_HASH: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn quoted_dotenv_and_comments_are_accepted_without_global_env_mutation() {
        let previous_id = std::env::var_os("TELEGRAM_API_ID");
        let previous_hash = std::env::var_os("TELEGRAM_API_HASH");
        let text =
            format!("# local values\nTELEGRAM_API_ID=12345\nTELEGRAM_API_HASH=\"{TEST_HASH}\"\n");
        let result = parse(&text).unwrap();
        assert_eq!(result.api_id, 12345);
        assert_eq!(result.api_hash, TEST_HASH);
        assert!(previous_id == std::env::var_os("TELEGRAM_API_ID"));
        assert!(previous_hash == std::env::var_os("TELEGRAM_API_HASH"));
    }

    #[test]
    fn debug_and_parser_errors_do_not_disclose_values() {
        let result = parse(&format!(
            "TELEGRAM_API_ID=12345\nTELEGRAM_API_HASH={TEST_HASH}\n"
        ))
        .unwrap();
        assert!(!format!("{result:?}").contains(TEST_HASH));
        assert!(!format!("{result:?}").contains("12345"));
        let error = parse(&format!(
            "TELEGRAM_API_ID=12345\nTELEGRAM_API_HASH=\"{TEST_HASH}\n"
        ))
        .unwrap_err();
        assert!(!error.to_string().contains(TEST_HASH));
        assert!(!format!("{error:?}").contains(TEST_HASH));
    }

    #[test]
    fn missing_invalid_and_duplicate_credentials_are_rejected() {
        assert_eq!(parse("").unwrap_err(), CredentialError::MissingOrInvalidId);
        assert_eq!(
            parse(&format!(
                "TELEGRAM_API_ID=-1\nTELEGRAM_API_HASH={TEST_HASH}\n"
            ))
            .unwrap_err(),
            CredentialError::MissingOrInvalidId
        );
        assert_eq!(
            parse("TELEGRAM_API_ID=12345\nTELEGRAM_API_HASH=invalid\n").unwrap_err(),
            CredentialError::MissingOrInvalidHash
        );
        assert_eq!(
            parse(&format!(
                "TELEGRAM_API_ID=12345\nTELEGRAM_API_ID=12\nTELEGRAM_API_HASH={TEST_HASH}\n"
            ))
            .unwrap_err(),
            CredentialError::DuplicateField
        );
    }

    #[test]
    fn relative_path_does_not_depend_on_cwd() {
        assert_eq!(
            validate_file(Path::new(".env")),
            Err(CredentialError::AbsolutePathRequired)
        );
    }
}
