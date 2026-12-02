//! User-bound protection of the TDLib database key. No plaintext fallback.
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret storage requires an absolute path")]
    RelativePath,
    #[error("secret storage could not be read or written")]
    Io,
    #[error("protected database key is corrupt or belongs to another user/machine")]
    Protection,
    #[error("OS-protected secret storage is unavailable on this platform")]
    Unsupported,
    #[error("OS random number generator failed")]
    Random,
}

pub struct DatabaseKey([u8; 32]);

impl fmt::Debug for DatabaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DatabaseKey([REDACTED])")
    }
}

impl Drop for DatabaseKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl DatabaseKey {
    pub fn expose(&self) -> &[u8; 32] {
        &self.0
    }
    fn generate() -> Result<Self, SecretError> {
        let mut key = Self([0; 32]);
        getrandom::fill(&mut key.0).map_err(|_| SecretError::Random)?;
        Ok(key)
    }
}

pub(crate) trait Protector {
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretError>;
    fn unprotect(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretError>;
}

/// DPAPI of the current Windows user; elsewhere nothing can protect a secret.
pub(crate) struct SystemProtector;

impl Protector for SystemProtector {
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
        #[cfg(windows)]
        {
            dpapi::UserProtector.protect(plaintext)
        }
        #[cfg(not(windows))]
        {
            let _ = plaintext;
            Err(SecretError::Unsupported)
        }
    }

    fn unprotect(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretError> {
        #[cfg(windows)]
        {
            dpapi::UserProtector.unprotect(ciphertext)
        }
        #[cfg(not(windows))]
        {
            let _ = ciphertext;
            Err(SecretError::Unsupported)
        }
    }
}

pub struct SystemSecrets;

impl SystemSecrets {
    /// Caller holds the session directory's writer lock. Corrupt existing keys
    /// are never replaced: doing so would make an existing TDLib DB unreadable.
    pub fn load_or_create(path: &Path) -> Result<DatabaseKey, SecretError> {
        #[cfg(windows)]
        {
            load_or_create(path, &dpapi::UserProtector)
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(SecretError::Unsupported)
        }
    }

    /// Only call after explicit logout and observed authorizationStateClosed.
    /// Deletes the protected session secret, never exported user files.
    pub fn remove_after_logout(path: &Path) -> Result<(), SecretError> {
        if !path.is_absolute() {
            return Err(SecretError::RelativePath);
        }
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(SecretError::Io),
        }
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn load_or_create(path: &Path, protector: &impl Protector) -> Result<DatabaseKey, SecretError> {
    if !path.is_absolute() {
        return Err(SecretError::RelativePath);
    }
    match std::fs::File::open(path) {
        Ok(file) => {
            let mut blob = Vec::new();
            file.take(65537)
                .read_to_end(&mut blob)
                .map_err(|_| SecretError::Io)?;
            if blob.is_empty() || blob.len() > 65536 {
                return Err(SecretError::Protection);
            }
            let plaintext = protector.unprotect(&blob)?;
            let key: [u8; 32] = plaintext
                .as_slice()
                .try_into()
                .map_err(|_| SecretError::Protection)?;
            Ok(DatabaseKey(key))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let key = DatabaseKey::generate()?;
            let protected = protector.protect(key.expose())?;
            let parent = path.parent().ok_or(SecretError::RelativePath)?;
            // Atomic no-clobber publication; only ciphertext reaches disk.
            let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| SecretError::Io)?;
            temp.write_all(&protected).map_err(|_| SecretError::Io)?;
            temp.as_file().sync_all().map_err(|_| SecretError::Io)?;
            temp.persist_noclobber(path).map_err(|_| SecretError::Io)?;
            Ok(key)
        }
        Err(_) => Err(SecretError::Io),
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod dpapi {
    use super::*;
    use std::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        size: u32,
        data: *mut u8,
    }
    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const DataBlob,
            description: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    struct Output(DataBlob);
    impl Drop for Output {
        fn drop(&mut self) {
            if !self.0.data.is_null() {
                // DPAPI owns this allocation; wipe before returning it to Windows.
                if self.0.size <= 65536 {
                    unsafe { std::slice::from_raw_parts_mut(self.0.data, self.0.size as usize) }
                        .zeroize();
                }
                unsafe {
                    LocalFree(self.0.data.cast());
                }
            }
        }
    }

    pub(super) struct UserProtector;
    impl UserProtector {
        fn transform(input: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>, SecretError> {
            if input.is_empty() || input.len() > 65536 {
                return Err(SecretError::Protection);
            }
            let input = DataBlob {
                size: input.len() as u32,
                data: input.as_ptr().cast_mut(),
            };
            let mut output = Output(DataBlob {
                size: 0,
                data: std::ptr::null_mut(),
            });
            // UI_FORBIDDEN, user-bound protection. Never LOCAL_MACHINE.
            let ok = unsafe {
                if protect {
                    CryptProtectData(
                        &input,
                        std::ptr::null(),
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        1,
                        &mut output.0,
                    )
                } else {
                    CryptUnprotectData(
                        &input,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        1,
                        &mut output.0,
                    )
                }
            };
            if ok == 0 || output.0.data.is_null() || output.0.size == 0 || output.0.size > 65536 {
                return Err(SecretError::Protection);
            }
            // Copy while Windows storage is alive; Output wipes/frees the original.
            Ok(Zeroizing::new(
                unsafe { std::slice::from_raw_parts(output.0.data, output.0.size as usize) }
                    .to_vec(),
            ))
        }
    }
    impl Protector for UserProtector {
        fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
            Ok(Self::transform(plaintext, true)?.to_vec())
        }
        fn unprotect(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretError> {
            Self::transform(ciphertext, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct TestProtector;
    // Deterministic test double only, never available through SystemSecrets.
    impl Protector for TestProtector {
        fn protect(&self, bytes: &[u8]) -> Result<Vec<u8>, SecretError> {
            Ok(std::iter::once(0x42)
                .chain(bytes.iter().map(|b| b ^ 0xa5))
                .collect())
        }
        fn unprotect(&self, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretError> {
            if bytes.len() != 33 || bytes[0] != 0x42 {
                return Err(SecretError::Protection);
            }
            Ok(Zeroizing::new(
                bytes[1..].iter().map(|b| b ^ 0xa5).collect(),
            ))
        }
    }
    #[test]
    fn persisted_key_is_reused_and_corrupt_data_is_not_replaced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("db-key.protected");
        let key = load_or_create(&path, &TestProtector).unwrap();
        let loaded = load_or_create(&path, &TestProtector).unwrap();
        assert!(key.expose() == loaded.expose());
        assert_eq!(format!("{key:?}"), "DatabaseKey([REDACTED])");
        std::fs::write(&path, b"broken").unwrap();
        assert!(load_or_create(&path, &TestProtector).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
        assert!(load_or_create(Path::new("relative"), &TestProtector).is_err());
    }
    #[test]
    fn logout_removes_only_the_secret_and_preserves_user_exports() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("db-key.protected");
        std::fs::write(&path, b"protected").unwrap();
        let export = root.path().join("exported-file.txt");
        std::fs::write(&export, b"user content").unwrap();
        SystemSecrets::remove_after_logout(&path).unwrap();
        SystemSecrets::remove_after_logout(&path).unwrap();
        assert!(export.exists());
        assert!(!path.exists());
    }
    #[cfg(windows)]
    #[test]
    fn real_windows_user_dpapi_roundtrip_and_tamper_detection() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("db-key.protected");
        let key = SystemSecrets::load_or_create(&path).unwrap();
        let loaded = SystemSecrets::load_or_create(&path).unwrap();
        assert!(key.expose() == loaded.expose());
        let mut ciphertext = std::fs::read(&path).unwrap();
        assert_ne!(ciphertext.len(), 32);
        let index = ciphertext.len() - 1;
        ciphertext[index] ^= 0x80;
        std::fs::write(&path, &ciphertext).unwrap();
        assert!(SystemSecrets::load_or_create(&path).is_err());
        assert!(std::fs::read(&path).unwrap() == ciphertext);
    }
}
