//! Hybrid signatures for GramVault's updates (#82).
//!
//! Every package is signed twice, in Minisign's format: with SLH-DSA-SHA2-128s,
//! post-quantum and resting on hash functions only, and with Ed25519. A
//! package is good only when both signatures hold and both name the version
//! that was announced, so breaking one algorithm is not enough to forge an
//! update, and an older package cannot be passed off as a newer one.
//!
//! Tauri's updater checks the SLH-DSA signature with its own `pubkey`;
//! [`verify`] checks both. Keys and signatures travel as Tauri wants them:
//! the base64 of the text of a Minisign public key or signature file.
//!
//! Both secret keys live in one key file, each encrypted by Minisign with the
//! same password (scrypt), so there is one file and one password to keep.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

const KEY_FILE_FORMAT: &str = "gramvault-update-keys";
const KEY_FILE_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("the {0} public key cannot be read")]
    Key(&'static str),
    #[error("the {0} public key is a key of another algorithm")]
    KeyAlgorithm(&'static str),
    #[error("the {0} signature cannot be read")]
    Signature(&'static str),
    #[error("the {0} signature is of another algorithm")]
    SignatureAlgorithm(&'static str),
    #[error("the {0} signature does not match the package")]
    Mismatch(&'static str),
    #[error("the {0} signature names no version")]
    NoVersion(&'static str),
    #[error("the {algorithm} signature is for version {signed}, not {announced}")]
    Version {
        algorithm: &'static str,
        signed: String,
        announced: String,
    },
    #[error("the key file cannot be read: {0}")]
    KeyFile(String),
    #[error("wrong password, or a damaged key file")]
    Password,
    #[error("signing failed: {0}")]
    Sign(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Algorithm {
    SlhDsa,
    Ed25519,
}

impl Algorithm {
    fn name(self) -> &'static str {
        match self {
            Algorithm::SlhDsa => "SLH-DSA",
            Algorithm::Ed25519 => "Ed25519",
        }
    }

    /// The first two bytes of a Minisign public key.
    fn key_tag(self) -> [u8; 2] {
        match self {
            Algorithm::SlhDsa => *b"SL",
            Algorithm::Ed25519 => *b"Ed",
        }
    }

    /// The first two bytes of a Minisign signature: for Ed25519 only the
    /// pre-hashed form, never the legacy one.
    fn signature_tag(self) -> [u8; 2] {
        match self {
            Algorithm::SlhDsa => *b"SL",
            Algorithm::Ed25519 => *b"ED",
        }
    }

    fn minisign(self) -> minisign::KeyAlgorithm {
        match self {
            Algorithm::SlhDsa => minisign::KeyAlgorithm::SlhDsa,
            Algorithm::Ed25519 => minisign::KeyAlgorithm::Ed25519,
        }
    }
}

/// The two public keys, each the base64 of a Minisign public key file. The
/// SLH-DSA one is also Tauri's updater `pubkey`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicKeys {
    pub slh_dsa: String,
    pub ed25519: String,
}

/// GramVault's own public keys, in packaging/update/public-keys.json.
pub const RELEASE_KEYS_JSON: &str = include_str!("../../../packaging/update/public-keys.json");

impl PublicKeys {
    /// The keys every GramVault build checks its updates with.
    pub fn release() -> Self {
        Self::from_json(RELEASE_KEYS_JSON).expect("packaging/update/public-keys.json is valid")
    }

    pub fn from_json(json: &str) -> Result<Self, Error> {
        serde_json::from_str(json).map_err(|error| Error::KeyFile(error.to_string()))
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("two strings serialize")
    }
}

/// A package's two signatures, each the base64 of a Minisign signature file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signatures {
    pub slh_dsa: String,
    pub ed25519: String,
}

/// Checks both signatures of `package`, and that both were made for
/// `version`: the version the update announced.
pub fn verify(
    package: &[u8],
    version: &str,
    signatures: &Signatures,
    keys: &PublicKeys,
) -> Result<(), Error> {
    verify_one(
        package,
        version,
        &signatures.slh_dsa,
        &keys.slh_dsa,
        Algorithm::SlhDsa,
    )?;
    verify_one(
        package,
        version,
        &signatures.ed25519,
        &keys.ed25519,
        Algorithm::Ed25519,
    )
}

fn verify_one(
    package: &[u8],
    version: &str,
    signature: &str,
    key: &str,
    algorithm: Algorithm,
) -> Result<(), Error> {
    let name = algorithm.name();
    let key_text = decode_text(key).ok_or(Error::Key(name))?;
    if tag(&key_text).ok_or(Error::Key(name))? != algorithm.key_tag() {
        return Err(Error::KeyAlgorithm(name));
    }
    let key = minisign_verify::PublicKey::decode(&key_text).map_err(|_| Error::Key(name))?;
    let signature_text = decode_text(signature).ok_or(Error::Signature(name))?;
    if tag(&signature_text).ok_or(Error::Signature(name))? != algorithm.signature_tag() {
        return Err(Error::SignatureAlgorithm(name));
    }
    let signature =
        minisign_verify::Signature::decode(&signature_text).map_err(|_| Error::Signature(name))?;
    key.verify(package, &signature, false)
        .map_err(|_| Error::Mismatch(name))?;
    // The trusted comment is covered by the signature just checked.
    let signed = signed_version(signature.trusted_comment()).ok_or(Error::NoVersion(name))?;
    if bare(signed) != bare(version) {
        return Err(Error::Version {
            algorithm: name,
            signed: signed.to_string(),
            announced: version.to_string(),
        });
    }
    Ok(())
}

/// The `version:` field of a trusted comment, as Tauri's updater reads it.
fn signed_version(trusted_comment: &str) -> Option<&str> {
    trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
}

fn bare(version: &str) -> &str {
    version.trim().trim_start_matches('v')
}

fn decode_text(base64: &str) -> Option<String> {
    String::from_utf8(STANDARD.decode(base64.trim()).ok()?).ok()
}

fn encode_text(text: &str) -> String {
    STANDARD.encode(text.as_bytes())
}

/// The algorithm of a Minisign key or signature file: the first two bytes of
/// the base64 on its second line.
fn tag(text: &str) -> Option<[u8; 2]> {
    let bytes = STANDARD.decode(text.lines().nth(1)?.trim()).ok()?;
    Some([*bytes.first()?, *bytes.get(1)?])
}

/// The updater targets with a package: the `{os}-{arch}-{bundle}` keys of
/// `platforms` in latest.json.
pub const WINDOWS_MSI: &str = "windows-x86_64-msi";
pub const LINUX_APPIMAGE: &str = "linux-x86_64-appimage";

/// One package in latest.json.
pub struct ManifestEntry<'a> {
    pub target: &'a str,
    pub url: &'a str,
    pub signatures: &'a Signatures,
}

/// latest.json, the file Tauri's updater reads: the version and, for each
/// target, the package's address and its SLH-DSA signature (`signature`, read
/// by Tauri) and Ed25519 one (`ed25519Signature`, read by GramVault).
pub fn manifest(version: &str, entries: &[ManifestEntry]) -> String {
    let platforms: serde_json::Map<String, serde_json::Value> = entries
        .iter()
        .map(|entry| {
            let value = serde_json::json!({
                "url": entry.url,
                "signature": entry.signatures.slh_dsa,
                "ed25519Signature": entry.signatures.ed25519,
            });
            (entry.target.to_string(), value)
        })
        .collect();
    let manifest = serde_json::json!({ "version": bare(version), "platforms": platforms });
    serde_json::to_string_pretty(&manifest).expect("JSON values serialize")
}

/// The two signatures of `target` in a latest.json already read.
pub fn manifest_signatures(manifest: &serde_json::Value, target: &str) -> Option<Signatures> {
    let entry = manifest.get("platforms")?.get(target)?;
    Some(Signatures {
        slh_dsa: entry.get("signature")?.as_str()?.to_string(),
        ed25519: entry.get("ed25519Signature")?.as_str()?.to_string(),
    })
}

/// The key file: both secret keys, encrypted with the same password, and
/// both public keys in the clear.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KeyFile {
    format: String,
    version: u32,
    /// Minisign secret key files, encrypted.
    slh_dsa: String,
    ed25519: String,
    public_keys: PublicKeys,
}

/// Creates both key pairs, protected by `password`. Returns the text of the
/// key file and the public keys.
pub fn generate(password: &str) -> Result<(String, PublicKeys), Error> {
    let (slh_secret, slh_public) = generate_one(Algorithm::SlhDsa, password)?;
    let (ed_secret, ed_public) = generate_one(Algorithm::Ed25519, password)?;
    let public_keys = PublicKeys {
        slh_dsa: slh_public,
        ed25519: ed_public,
    };
    let file = KeyFile {
        format: KEY_FILE_FORMAT.to_string(),
        version: KEY_FILE_VERSION,
        slh_dsa: slh_secret,
        ed25519: ed_secret,
        public_keys: public_keys.clone(),
    };
    let text = serde_json::to_string_pretty(&file).expect("strings serialize");
    Ok((text, public_keys))
}

fn generate_one(algorithm: Algorithm, password: &str) -> Result<(String, String), Error> {
    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_encrypted_keypair(
        algorithm.minisign(),
        Some(password.to_string()),
    )
    .map_err(|error| Error::Sign(error.to_string()))?;
    let secret = sk
        .to_box(Some(&format!("GramVault update key, {}", algorithm.name())))
        .map_err(|error| Error::Sign(error.to_string()))?
        .into_string();
    let public = pk
        .to_box()
        .map_err(|error| Error::Sign(error.to_string()))?
        .into_string();
    Ok((secret, encode_text(&public)))
}

fn read_key_file(text: &str) -> Result<KeyFile, Error> {
    // The most likely mix-up: the public keys `generate` prints, pasted where
    // the key file belongs (the 1.5.0 release secret).
    if PublicKeys::from_json(text).is_ok() {
        return Err(Error::KeyFile(
            "this is the public keys JSON, not the key file: use the whole file `generate` wrote"
                .to_string(),
        ));
    }
    let file: KeyFile =
        serde_json::from_str(text).map_err(|error| Error::KeyFile(error.to_string()))?;
    if file.format != KEY_FILE_FORMAT || file.version != KEY_FILE_VERSION {
        return Err(Error::KeyFile(format!(
            "not a {KEY_FILE_FORMAT} file, version {KEY_FILE_VERSION}"
        )));
    }
    Ok(file)
}

/// The public keys of a key file; no password needed.
pub fn public_keys(key_file: &str) -> Result<PublicKeys, Error> {
    Ok(read_key_file(key_file)?.public_keys)
}

/// Both secret keys, decrypted, ready to sign.
pub struct SigningKeys {
    slh_dsa: minisign::SecretKey,
    ed25519: minisign::SecretKey,
    public_keys: PublicKeys,
}

impl SigningKeys {
    /// Opens a key file. Each secret key is checked against its public key.
    pub fn open(key_file: &str, password: &str) -> Result<Self, Error> {
        let file = read_key_file(key_file)?;
        let slh_dsa = open_one(
            &file.slh_dsa,
            &file.public_keys.slh_dsa,
            Algorithm::SlhDsa,
            password,
        )?;
        let ed25519 = open_one(
            &file.ed25519,
            &file.public_keys.ed25519,
            Algorithm::Ed25519,
            password,
        )?;
        Ok(Self {
            slh_dsa,
            ed25519,
            public_keys: file.public_keys,
        })
    }

    pub fn public_keys(&self) -> &PublicKeys {
        &self.public_keys
    }

    /// Signs a package for `version`, then checks the two signatures as the
    /// app will. `file_name` goes in the trusted comment.
    pub fn sign(
        &self,
        package: &[u8],
        file_name: &str,
        version: &str,
    ) -> Result<Signatures, Error> {
        if [file_name, version]
            .iter()
            .any(|field| field.is_empty() || field.contains(['\t', '\n', '\r']))
        {
            return Err(Error::Sign(
                "the file name and the version must be one line without tabs".to_string(),
            ));
        }
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default();
        let comment = format!(
            "timestamp:{timestamp}\tfile:{file_name}\tversion:{}",
            bare(version)
        );
        let sign_with = |key: &minisign::SecretKey| -> Result<String, Error> {
            let untrusted = format!(
                "signature from GramVault update key, {}",
                algorithm_of(key).name()
            );
            let signature = minisign::sign(None, key, package, Some(&comment), Some(&untrusted))
                .map_err(|error| Error::Sign(error.to_string()))?;
            Ok(encode_text(&signature.into_string()))
        };
        let signatures = Signatures {
            slh_dsa: sign_with(&self.slh_dsa)?,
            ed25519: sign_with(&self.ed25519)?,
        };
        verify(package, version, &signatures, &self.public_keys)?;
        Ok(signatures)
    }
}

fn algorithm_of(key: &minisign::SecretKey) -> Algorithm {
    match key.algorithm() {
        minisign::KeyAlgorithm::SlhDsa => Algorithm::SlhDsa,
        minisign::KeyAlgorithm::Ed25519 => Algorithm::Ed25519,
    }
}

fn open_one(
    secret: &str,
    public: &str,
    algorithm: Algorithm,
    password: &str,
) -> Result<minisign::SecretKey, Error> {
    let sk = minisign::SecretKeyBox::from_string(secret)
        .and_then(|secret| secret.into_secret_key(Some(password.to_string())))
        .map_err(|_| Error::Password)?;
    let expected = decode_text(public)
        .and_then(|text| minisign::PublicKeyBox::from_string(&text).ok())
        .and_then(|public| public.into_public_key().ok())
        .ok_or(Error::Key(algorithm.name()))?;
    let derived = minisign::PublicKey::from_secret_key(&sk).map_err(|_| Error::Password)?;
    if sk.algorithm() != algorithm.minisign() || derived != expected {
        return Err(Error::KeyFile(format!(
            "the {} secret key does not match its public key",
            algorithm.name()
        )));
    }
    Ok(sk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    const PASSWORD: &str = "a test password, not a real one";
    const PACKAGE: &[u8] = b"GramVault 1.5.0 package bytes";

    struct Fixture {
        key_file: String,
        keys: PublicKeys,
        signatures: Signatures,
    }

    /// One key file and one signed package for every test: SLH-DSA signing and
    /// scrypt are slow in a debug build.
    fn fixture() -> &'static Fixture {
        static FIXTURE: OnceLock<Fixture> = OnceLock::new();
        FIXTURE.get_or_init(|| {
            let (key_file, keys) = generate(PASSWORD).unwrap();
            let signing = SigningKeys::open(&key_file, PASSWORD).unwrap();
            let signatures = signing
                .sign(PACKAGE, "gramvault-1.5.0-x64.msi", "1.5.0")
                .unwrap();
            Fixture {
                key_file,
                keys,
                signatures,
            }
        })
    }

    fn unencrypted_pair(algorithm: Algorithm) -> (minisign::SecretKey, String) {
        let minisign::KeyPair { pk, sk } =
            minisign::KeyPair::generate_unencrypted_keypair(algorithm.minisign()).unwrap();
        (sk, encode_text(&pk.to_box().unwrap().into_string()))
    }

    fn sign_raw(key: &minisign::SecretKey, package: &[u8], comment: &str) -> String {
        encode_text(
            &minisign::sign(None, key, package, Some(comment), None)
                .unwrap()
                .into_string(),
        )
    }

    #[test]
    fn a_signed_package_passes_with_or_without_the_v() {
        let f = fixture();
        assert_eq!(verify(PACKAGE, "1.5.0", &f.signatures, &f.keys), Ok(()));
        assert_eq!(verify(PACKAGE, "v1.5.0", &f.signatures, &f.keys), Ok(()));
        assert_eq!(public_keys(&f.key_file).unwrap(), f.keys);
        assert_eq!(PublicKeys::from_json(&f.keys.to_json()).unwrap(), f.keys);
    }

    #[test]
    fn a_changed_package_fails() {
        let f = fixture();
        let mut changed = PACKAGE.to_vec();
        changed[0] ^= 1;
        assert_eq!(
            verify(&changed, "1.5.0", &f.signatures, &f.keys),
            Err(Error::Mismatch("SLH-DSA"))
        );
    }

    #[test]
    fn another_version_fails_so_an_old_package_cannot_pass_for_a_new_one() {
        let f = fixture();
        assert_eq!(
            verify(PACKAGE, "1.6.0", &f.signatures, &f.keys),
            Err(Error::Version {
                algorithm: "SLH-DSA",
                signed: "1.5.0".into(),
                announced: "1.6.0".into()
            })
        );
    }

    #[test]
    fn both_signatures_are_needed() {
        let f = fixture();
        // A valid SLH-DSA signature with an Ed25519 one from another key: the
        // case where only the post-quantum key holds.
        let (other, _) = unencrypted_pair(Algorithm::Ed25519);
        let forged = Signatures {
            slh_dsa: f.signatures.slh_dsa.clone(),
            ed25519: sign_raw(&other, PACKAGE, "timestamp:0\tfile:x\tversion:1.5.0"),
        };
        assert_eq!(
            verify(PACKAGE, "1.5.0", &forged, &f.keys),
            Err(Error::Mismatch("Ed25519"))
        );
        // And the other way round.
        let (other, _) = unencrypted_pair(Algorithm::SlhDsa);
        let forged = Signatures {
            slh_dsa: sign_raw(&other, PACKAGE, "timestamp:0\tfile:x\tversion:1.5.0"),
            ed25519: f.signatures.ed25519.clone(),
        };
        assert_eq!(
            verify(PACKAGE, "1.5.0", &forged, &f.keys),
            Err(Error::Mismatch("SLH-DSA"))
        );
        let missing = Signatures {
            slh_dsa: f.signatures.slh_dsa.clone(),
            ed25519: String::new(),
        };
        assert_eq!(
            verify(PACKAGE, "1.5.0", &missing, &f.keys),
            Err(Error::Signature("Ed25519"))
        );
    }

    #[test]
    fn keys_and_signatures_must_be_of_their_own_algorithm() {
        let f = fixture();
        let swapped = Signatures {
            slh_dsa: f.signatures.ed25519.clone(),
            ed25519: f.signatures.slh_dsa.clone(),
        };
        assert_eq!(
            verify(PACKAGE, "1.5.0", &swapped, &f.keys),
            Err(Error::SignatureAlgorithm("SLH-DSA"))
        );
        let two_ed25519 = PublicKeys {
            slh_dsa: f.keys.ed25519.clone(),
            ed25519: f.keys.ed25519.clone(),
        };
        assert_eq!(
            verify(PACKAGE, "1.5.0", &f.signatures, &two_ed25519),
            Err(Error::KeyAlgorithm("SLH-DSA"))
        );
    }

    #[test]
    fn a_signature_without_a_version_fails() {
        let f = fixture();
        let (slh, slh_key) = unencrypted_pair(Algorithm::SlhDsa);
        let (ed, ed_key) = unencrypted_pair(Algorithm::Ed25519);
        let keys = PublicKeys {
            slh_dsa: slh_key,
            ed25519: ed_key,
        };
        let signatures = Signatures {
            slh_dsa: sign_raw(&slh, PACKAGE, "timestamp:0\tfile:x"),
            ed25519: sign_raw(&ed, PACKAGE, "timestamp:0\tfile:x"),
        };
        assert_eq!(
            verify(PACKAGE, "1.5.0", &signatures, &keys),
            Err(Error::NoVersion("SLH-DSA"))
        );
        assert!(f.keys != keys);
    }

    #[test]
    fn the_public_keys_are_not_taken_for_the_key_file() {
        let f = fixture();
        let error = SigningKeys::open(&f.keys.to_json(), PASSWORD)
            .err()
            .unwrap();
        assert!(matches!(error, Error::KeyFile(message) if message.contains("public keys")));
    }

    #[test]
    fn the_wrong_password_opens_nothing() {
        let f = fixture();
        assert!(matches!(
            SigningKeys::open(&f.key_file, "not the password"),
            Err(Error::Password)
        ));
    }

    #[test]
    fn a_name_or_version_with_a_tab_is_refused() {
        let (slh, slh_key) = unencrypted_pair(Algorithm::SlhDsa);
        let (ed, ed_key) = unencrypted_pair(Algorithm::Ed25519);
        let signing = SigningKeys {
            slh_dsa: slh,
            ed25519: ed,
            public_keys: PublicKeys {
                slh_dsa: slh_key,
                ed25519: ed_key,
            },
        };
        assert!(matches!(
            signing.sign(PACKAGE, "a\tversion:9.9.9", "1.5.0"),
            Err(Error::Sign(_))
        ));
        assert!(matches!(
            signing.sign(PACKAGE, "a.msi", "1.5.0\n"),
            Err(Error::Sign(_))
        ));
    }

    #[test]
    fn latest_json_carries_both_signatures_of_each_package() {
        let f = fixture();
        let text = manifest(
            "v1.5.0",
            &[ManifestEntry {
                target: WINDOWS_MSI,
                url: "https://example.org/a.msi",
                signatures: &f.signatures,
            }],
        );
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], "1.5.0");
        assert_eq!(
            json["platforms"][WINDOWS_MSI]["url"],
            "https://example.org/a.msi"
        );
        assert_eq!(
            manifest_signatures(&json, WINDOWS_MSI),
            Some(f.signatures.clone())
        );
        assert_eq!(manifest_signatures(&json, LINUX_APPIMAGE), None);
        let signatures = manifest_signatures(&json, WINDOWS_MSI).unwrap();
        assert_eq!(
            verify(
                PACKAGE,
                json["version"].as_str().unwrap(),
                &signatures,
                &f.keys
            ),
            Ok(())
        );
    }

    #[test]
    fn the_keys_in_the_repository_are_one_slh_dsa_and_one_ed25519() {
        let keys = PublicKeys::release();
        for (key, algorithm) in [
            (&keys.slh_dsa, Algorithm::SlhDsa),
            (&keys.ed25519, Algorithm::Ed25519),
        ] {
            let text = decode_text(key).unwrap();
            assert_eq!(tag(&text), Some(algorithm.key_tag()));
            minisign_verify::PublicKey::decode(&text).unwrap();
        }
    }

    #[test]
    fn tauri_conf_has_the_same_slh_dsa_key_and_requires_a_signed_version() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../../../apps/desktop/tauri.conf.json")).unwrap();
        let updater = &conf["plugins"]["updater"];
        assert_eq!(updater["pubkey"], PublicKeys::release().slh_dsa.as_str());
        assert_eq!(updater["requireSignedVersion"], true);
        assert_eq!(
            updater["endpoints"],
            serde_json::json!([
                "https://github.com/Mik1810/GramVault/releases/latest/download/latest.json"
            ])
        );
    }

    #[test]
    fn tauri_reads_the_slh_dsa_key_and_signature() {
        // What tauri-plugin-updater 2.14 does with `pubkey` and the `.sig`
        // file: base64 text, decoded by minisign-verify, legacy allowed.
        let f = fixture();
        let key =
            minisign_verify::PublicKey::decode(&decode_text(&f.keys.slh_dsa).unwrap()).unwrap();
        let signature =
            minisign_verify::Signature::decode(&decode_text(&f.signatures.slh_dsa).unwrap())
                .unwrap();
        key.verify(PACKAGE, &signature, true).unwrap();
        assert_eq!(signed_version(signature.trusted_comment()), Some("1.5.0"));
    }
}
