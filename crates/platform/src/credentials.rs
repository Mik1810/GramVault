use crate::secrets::{Protector, SecretError, SystemProtector};
use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

const MAX_ENV_BYTES: u64 = 64 * 1024;

/// File in the data folder with the API credentials entered at first launch,
/// protected with DPAPI for the current Windows user (#28).
pub const PROTECTED_FILE: &str = "telegram-api.protected";

#[derive(Debug, PartialEq, Eq)]
pub enum CredentialError {
    AbsolutePathRequired,
    Unreadable,
    TooLarge,
    Syntax,
    DuplicateField,
    MissingOrInvalidId,
    MissingOrInvalidHash,
    Unwritable,
    /// Damaged, or protected by another Windows user or PC.
    Protection,
    /// No system keyring to protect them (Linux without Secret Service).
    Keyring,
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
            Self::Unwritable => "the credential file could not be written",
            Self::Protection => {
                "the protected credentials are damaged or belong to another Windows user"
            }
            Self::Keyring => "no system keyring is available to protect the credentials",
        };
        f.write_str(message)
    }
}

impl std::error::Error for CredentialError {}

pub struct Credentials {
    api_id: i32,
    api_hash: String,
}

fn valid_id(text: &str) -> Result<i32, CredentialError> {
    text.parse::<i32>()
        .ok()
        .filter(|value| *value > 0)
        .ok_or(CredentialError::MissingOrInvalidId)
}

fn valid_hash(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Credentials {
    /// Values typed by the user; spaces around them are ignored.
    pub fn new(api_id: &str, api_hash: &str) -> Result<Self, CredentialError> {
        let api_id = valid_id(api_id.trim())?;
        let api_hash = api_hash.trim();
        if !valid_hash(api_hash) {
            return Err(CredentialError::MissingOrInvalidHash);
        }
        Ok(Self {
            api_id,
            api_hash: api_hash.to_ascii_lowercase(),
        })
    }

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
    let api_id = valid_id(id.as_deref().unwrap_or_default())?;
    let api_hash = hash
        .filter(|value| valid_hash(value))
        .ok_or(CredentialError::MissingOrInvalidHash)?;
    Ok(Credentials { api_id, api_hash })
}

fn read_bytes(path: &Path) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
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
    Ok(bytes)
}

pub fn read_file(path: &Path) -> Result<Credentials, CredentialError> {
    let bytes = read_bytes(path)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| CredentialError::Syntax)?;
    parse(text)
}

pub fn validate_file(path: &Path) -> Result<(), CredentialError> {
    read_file(path).map(|_| ())
}

/// Credentials saved by [`store_protected`]; readable only by the same
/// Windows user on the same PC.
pub fn read_protected(path: &Path) -> Result<Credentials, CredentialError> {
    read_protected_with(path, &SystemProtector)
}

/// Replaces the saved credentials atomically. Only ciphertext reaches disk.
pub fn store_protected(path: &Path, credentials: &Credentials) -> Result<(), CredentialError> {
    store_protected_with(path, credentials, &SystemProtector)
}

fn protection(error: SecretError) -> CredentialError {
    match error {
        SecretError::Unsupported => CredentialError::Keyring,
        _ => CredentialError::Protection,
    }
}

fn read_protected_with(
    path: &Path,
    protector: &impl Protector,
) -> Result<Credentials, CredentialError> {
    let blob = read_bytes(path)?;
    if blob.is_empty() {
        return Err(CredentialError::Protection);
    }
    let plain = protector.unprotect(&blob).map_err(protection)?;
    let text = std::str::from_utf8(&plain).map_err(|_| CredentialError::Protection)?;
    parse(text)
}

fn store_protected_with(
    path: &Path,
    credentials: &Credentials,
    protector: &impl Protector,
) -> Result<(), CredentialError> {
    if !path.is_absolute() {
        return Err(CredentialError::AbsolutePathRequired);
    }
    let text = Zeroizing::new(format!(
        "TELEGRAM_API_ID={}\nTELEGRAM_API_HASH={}\n",
        credentials.api_id, credentials.api_hash
    ));
    let blob = protector.protect(text.as_bytes()).map_err(protection)?;
    let parent = path.parent().ok_or(CredentialError::Unwritable)?;
    std::fs::create_dir_all(parent).map_err(|_| CredentialError::Unwritable)?;
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| CredentialError::Unwritable)?;
    temp.write_all(&blob)
        .map_err(|_| CredentialError::Unwritable)?;
    temp.as_file()
        .sync_all()
        .map_err(|_| CredentialError::Unwritable)?;
    temp.persist(path)
        .map_err(|_| CredentialError::Unwritable)?;
    Ok(())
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

    struct TestProtector;
    // Deterministic test double only, never available through SystemProtector.
    impl Protector for TestProtector {
        fn protect(&self, bytes: &[u8]) -> Result<Vec<u8>, crate::secrets::SecretError> {
            Ok(std::iter::once(0x42)
                .chain(bytes.iter().map(|b| b ^ 0xa5))
                .collect())
        }
        fn unprotect(
            &self,
            bytes: &[u8],
        ) -> Result<Zeroizing<Vec<u8>>, crate::secrets::SecretError> {
            if bytes.first() != Some(&0x42) {
                return Err(crate::secrets::SecretError::Protection);
            }
            Ok(Zeroizing::new(
                bytes[1..].iter().map(|b| b ^ 0xa5).collect(),
            ))
        }
    }

    #[test]
    fn typed_values_are_trimmed_and_validated() {
        let typed =
            Credentials::new(" 12345 ", &format!(" {} ", TEST_HASH.to_uppercase())).unwrap();
        assert_eq!(typed.api_id(), 12345);
        assert_eq!(typed.api_hash(), TEST_HASH);
        assert_eq!(
            Credentials::new("0", TEST_HASH).unwrap_err(),
            CredentialError::MissingOrInvalidId
        );
        assert_eq!(
            Credentials::new("abc", TEST_HASH).unwrap_err(),
            CredentialError::MissingOrInvalidId
        );
        assert_eq!(
            Credentials::new("12345", "short").unwrap_err(),
            CredentialError::MissingOrInvalidHash
        );
    }

    #[test]
    fn protected_file_round_trips_and_holds_no_plaintext() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("nested").join(PROTECTED_FILE);
        let saved = Credentials::new("12345", TEST_HASH).unwrap();
        store_protected_with(&path, &saved, &TestProtector).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            !bytes
                .windows(TEST_HASH.len())
                .any(|w| w == TEST_HASH.as_bytes())
        );
        let loaded = read_protected_with(&path, &TestProtector).unwrap();
        assert_eq!(loaded.api_id(), 12345);
        assert_eq!(loaded.api_hash(), TEST_HASH);
        // Saving again replaces the previous credentials.
        let other = Credentials::new("777", &"f".repeat(32)).unwrap();
        store_protected_with(&path, &other, &TestProtector).unwrap();
        assert_eq!(
            read_protected_with(&path, &TestProtector).unwrap().api_id(),
            777
        );
        std::fs::write(&path, b"broken").unwrap();
        assert_eq!(
            read_protected_with(&path, &TestProtector).unwrap_err(),
            CredentialError::Protection
        );
        assert_eq!(
            store_protected_with(Path::new("relative"), &saved, &TestProtector).unwrap_err(),
            CredentialError::AbsolutePathRequired
        );
    }

    #[cfg(windows)]
    #[test]
    fn real_windows_dpapi_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(PROTECTED_FILE);
        store_protected(&path, &Credentials::new("12345", TEST_HASH).unwrap()).unwrap();
        assert_eq!(read_protected(&path).unwrap().api_hash(), TEST_HASH);
        let mut blob = std::fs::read(&path).unwrap();
        let last = blob.len() - 1;
        blob[last] ^= 0x80;
        std::fs::write(&path, &blob).unwrap();
        assert_eq!(
            read_protected(&path).unwrap_err(),
            CredentialError::Protection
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
