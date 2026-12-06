//! User-bound protection of the TDLib database key and of other small
//! secrets of the user, such as the archive key of an encrypted archive
//! (#90). No plaintext fallback.
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use zeroize::Zeroize;
pub use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret storage requires an absolute path")]
    RelativePath,
    #[error("secret storage could not be read or written")]
    Io,
    #[error("protected database key is corrupt or belongs to another user/machine")]
    Protection,
    /// No DPAPI, or on Linux no system keyring (Secret Service).
    #[error("OS-protected secret storage is unavailable (no system keyring)")]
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

/// DPAPI of the current Windows user; on Linux the system keyring. Elsewhere
/// nothing can protect a secret, and nothing is saved.
pub(crate) struct SystemProtector;

impl Protector for SystemProtector {
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
        #[cfg(windows)]
        {
            dpapi::UserProtector.protect(plaintext)
        }
        #[cfg(target_os = "linux")]
        {
            keyring::UserProtector.protect(plaintext)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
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
        #[cfg(target_os = "linux")]
        {
            keyring::UserProtector.unprotect(ciphertext)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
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
        #[cfg(any(windows, target_os = "linux"))]
        {
            load_or_create(path, &SystemProtector)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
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

/// A small secret of the user (at most 64 KiB) in a file protected like the
/// database key: the archive key of an encrypted archive (#90). Only
/// ciphertext reaches disk; without DPAPI or a system keyring nothing is
/// saved.
pub struct ProtectedFile;

impl ProtectedFile {
    /// Replaces the file atomically, creating its folder if needed.
    pub fn store(path: &Path, plaintext: &[u8]) -> Result<(), SecretError> {
        store(path, plaintext, &SystemProtector)
    }

    /// The secret, or `None` when the file does not exist. A file damaged
    /// or protected by another user or PC is [`SecretError::Protection`].
    pub fn read(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
        read(path, &SystemProtector)
    }

    /// Removes the file; one already gone is fine.
    pub fn remove(path: &Path) -> Result<(), SecretError> {
        SystemSecrets::remove_after_logout(path)
    }
}

#[cfg_attr(not(any(windows, target_os = "linux", test)), allow(dead_code))]
fn load_or_create(path: &Path, protector: &impl Protector) -> Result<DatabaseKey, SecretError> {
    if let Some(plaintext) = read(path, protector)? {
        let key: [u8; 32] = plaintext
            .as_slice()
            .try_into()
            .map_err(|_| SecretError::Protection)?;
        return Ok(DatabaseKey(key));
    }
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

fn read(
    path: &Path,
    protector: &impl Protector,
) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
    if !path.is_absolute() {
        return Err(SecretError::RelativePath);
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(SecretError::Io),
    };
    let mut blob = Vec::new();
    file.take(65537)
        .read_to_end(&mut blob)
        .map_err(|_| SecretError::Io)?;
    if blob.is_empty() || blob.len() > 65536 {
        return Err(SecretError::Protection);
    }
    protector.unprotect(&blob).map(Some)
}

fn store(path: &Path, plaintext: &[u8], protector: &impl Protector) -> Result<(), SecretError> {
    if !path.is_absolute() {
        return Err(SecretError::RelativePath);
    }
    let protected = protector.protect(plaintext)?;
    let parent = path.parent().ok_or(SecretError::RelativePath)?;
    std::fs::create_dir_all(parent).map_err(|_| SecretError::Io)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| SecretError::Io)?;
    temp.write_all(&protected).map_err(|_| SecretError::Io)?;
    temp.as_file().sync_all().map_err(|_| SecretError::Io)?;
    temp.persist(path).map_err(|_| SecretError::Io)?;
    Ok(())
}

/// Linux (#60): the system keyring, reached through the Secret Service API
/// over D-Bus (GNOME Keyring, KWallet), keeps one random 256-bit key of this
/// user. Files are sealed with XChaCha20-Poly1305 under it, so the files on
/// disk stay as on Windows: ciphertext only. Without a keyring nothing is
/// saved; there is no plaintext fallback.
#[cfg(target_os = "linux")]
mod keyring {
    use super::*;
    use chacha20poly1305::aead::{Aead, KeyInit};
    use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
    use secret_service::EncryptionType;
    use secret_service::blocking::SecretService;
    use std::collections::HashMap;

    /// Format marker of a sealed file: version 1, then the 24-byte nonce.
    const MAGIC: &[u8; 4] = b"GVK1";
    const NONCE: usize = 24;
    const LABEL: &str = "GramVault file protection";
    const ATTRIBUTES: [(&str, &str); 2] =
        [("application", "GramVault"), ("purpose", "file-protection")];

    /// The blocking D-Bus calls run on their own thread: called from the
    /// session's async runtime, they would stall it.
    fn apart<T: Send>(
        work: impl FnOnce() -> Result<T, SecretError> + Send,
    ) -> Result<T, SecretError> {
        std::thread::scope(|scope| {
            scope
                .spawn(work)
                .join()
                .unwrap_or(Err(SecretError::Protection))
        })
    }

    /// The key from the keyring; with `create`, made and stored the first time.
    fn key(create: bool) -> Result<Zeroizing<[u8; 32]>, SecretError> {
        apart(move || {
            // No session bus or no Secret Service provider: no keyring.
            let service =
                SecretService::connect(EncryptionType::Dh).map_err(|_| SecretError::Unsupported)?;
            let attributes: HashMap<&str, &str> = ATTRIBUTES.into_iter().collect();
            let found = service
                .search_items(attributes.clone())
                .map_err(|_| SecretError::Unsupported)?;
            if let Some(item) = found.unlocked.first().or(found.locked.first()) {
                // A locked keyring asks the user to unlock it, as other apps do.
                if item.is_locked().map_err(|_| SecretError::Protection)? {
                    item.unlock().map_err(|_| SecretError::Protection)?;
                }
                let secret =
                    Zeroizing::new(item.get_secret().map_err(|_| SecretError::Protection)?);
                let key: [u8; 32] = secret
                    .as_slice()
                    .try_into()
                    .map_err(|_| SecretError::Protection)?;
                return Ok(Zeroizing::new(key));
            }
            if !create {
                // Sealed files exist but their key is gone: they stay unreadable.
                return Err(SecretError::Protection);
            }
            // A desktop login creates the default keyring; without one (a fresh
            // account, WSL) it is created here, as libsecret apps do, and the
            // keyring asks the user to choose its password.
            let collection = match service.get_default_collection() {
                Ok(collection) => collection,
                Err(_) => service
                    .create_collection("Login", "default")
                    .map_err(|_| SecretError::Unsupported)?,
            };
            if collection
                .is_locked()
                .map_err(|_| SecretError::Protection)?
            {
                collection.unlock().map_err(|_| SecretError::Protection)?;
            }
            let mut key = Zeroizing::new([0u8; 32]);
            getrandom::fill(key.as_mut()).map_err(|_| SecretError::Random)?;
            collection
                .create_item(
                    LABEL,
                    attributes,
                    key.as_ref(),
                    false,
                    "application/octet-stream",
                )
                .map_err(|_| SecretError::Protection)?;
            Ok(key)
        })
    }

    pub(super) struct UserProtector;

    impl Protector for UserProtector {
        fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
            if plaintext.is_empty() || plaintext.len() > 65536 {
                return Err(SecretError::Protection);
            }
            let key = key(true)?;
            let mut nonce = [0u8; NONCE];
            getrandom::fill(&mut nonce).map_err(|_| SecretError::Random)?;
            let cipher = XChaCha20Poly1305::new(&Key::from(*key));
            let sealed = cipher
                .encrypt(&XNonce::from(nonce), plaintext)
                .map_err(|_| SecretError::Protection)?;
            let mut out = Vec::with_capacity(MAGIC.len() + NONCE + sealed.len());
            out.extend_from_slice(MAGIC);
            out.extend_from_slice(&nonce);
            out.extend_from_slice(&sealed);
            Ok(out)
        }

        fn unprotect(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretError> {
            let body = ciphertext
                .strip_prefix(MAGIC.as_slice())
                .ok_or(SecretError::Protection)?;
            if body.len() <= NONCE || body.len() > 65536 + NONCE + 16 {
                return Err(SecretError::Protection);
            }
            let (nonce, sealed) = body.split_at(NONCE);
            let nonce: [u8; NONCE] = nonce.try_into().map_err(|_| SecretError::Protection)?;
            let key = key(false)?;
            let cipher = XChaCha20Poly1305::new(&Key::from(*key));
            cipher
                .decrypt(&XNonce::from(nonce), sealed)
                .map(Zeroizing::new)
                .map_err(|_| SecretError::Protection)
        }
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
            if bytes.len() < 2 || bytes[0] != 0x42 {
                return Err(SecretError::Protection);
            }
            Ok(Zeroizing::new(
                bytes[1..].iter().map(|b| b ^ 0xa5).collect(),
            ))
        }
    }
    #[test]
    fn protected_file_round_trips_replaces_and_reports_damage() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config").join("archive-key.protected");
        assert!(read(&path, &TestProtector).unwrap().is_none());
        store(&path, b"first secret", &TestProtector).unwrap();
        assert!(
            !std::fs::read(&path)
                .unwrap()
                .windows(6)
                .any(|w| w == b"secret")
        );
        store(&path, b"second secret", &TestProtector).unwrap();
        assert_eq!(
            read(&path, &TestProtector).unwrap().unwrap().as_slice(),
            b"second secret"
        );
        std::fs::write(&path, b"broken").unwrap();
        assert!(matches!(
            read(&path, &TestProtector),
            Err(SecretError::Protection)
        ));
        assert!(matches!(
            store(Path::new("relative"), b"x", &TestProtector),
            Err(SecretError::RelativePath)
        ));
        ProtectedFile::remove(&path).unwrap();
        ProtectedFile::remove(&path).unwrap();
        assert!(read(&path, &TestProtector).unwrap().is_none());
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
    #[cfg(windows)]
    #[test]
    fn real_windows_protected_file_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config").join("archive-key.protected");
        ProtectedFile::store(&path, b"AGE-SECRET-KEY-PQ-1 synthetic").unwrap();
        assert!(
            !std::fs::read(&path)
                .unwrap()
                .windows(10)
                .any(|w| w == b"AGE-SECRET")
        );
        assert_eq!(
            ProtectedFile::read(&path).unwrap().unwrap().as_slice(),
            b"AGE-SECRET-KEY-PQ-1 synthetic"
        );
    }
}
