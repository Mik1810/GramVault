//! The synced folders of one archive, kept beside its catalog: rebuilding the
//! catalog from the channel replaces it, so they cannot live inside it.
//! Losing these files loses the settings and costs a re-read, nothing more.
use super::{
    auto::{Memory, Paused},
    exclude::Exclusions,
};
use gramvault_domain::{Hash256, NodeId, VersionId};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const CONFIG: &str = "sync.json";
const CACHE: &str = "sync-cache.json";
const MEMORY: &str = "sync-memory.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRun {
    pub finished_at: String,
    pub uploaded: u64,
    pub skipped: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncFolder {
    pub id: Uuid,
    /// The folder on this PC.
    pub source: PathBuf,
    /// The archive folder it is copied into; a rename or a move keeps it.
    pub target: NodeId,
    #[serde(default)]
    pub last_run: Option<LastRun>,
    /// Synced by itself while GramVault runs; off until the user turns it on.
    #[serde(default)]
    pub automatic: bool,
    /// The automatic sync waits for the user to look at the changes.
    #[serde(default)]
    pub paused: Option<Paused>,
    /// Why the last automatic sync did not happen, as an error code.
    #[serde(default)]
    pub error: Option<String>,
    /// What the user leaves out of it.
    #[serde(default)]
    pub exclude: Exclusions,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    pub folders: Vec<SyncFolder>,
}

/// The SHA-256 of a file as it was, so that an unchanged file is not read
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedHash {
    pub size: u64,
    /// Modification time in nanoseconds since 1970.
    pub modified: u64,
    pub sha256: Hash256,
}

/// By path below the synced folder, with `/`.
pub type HashCache = BTreeMap<String, CachedHash>;

fn read<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::from),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

fn write(folder: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(folder.join(name))
        .map_err(|error| error.error)?;
    Ok(())
}

impl SyncConfig {
    /// `folder` is the archive's folder on this PC.
    pub fn load(folder: &Path) -> io::Result<Self> {
        read(&folder.join(CONFIG))
    }

    pub fn save(&self, folder: &Path) -> io::Result<()> {
        write(folder, CONFIG, self)
    }

    /// The hashes remembered for one synced folder; an unreadable cache only
    /// means reading the files again.
    pub fn load_cache(folder: &Path, id: Uuid) -> HashCache {
        read::<BTreeMap<Uuid, HashCache>>(&folder.join(CACHE))
            .ok()
            .and_then(|mut all| all.remove(&id))
            .unwrap_or_default()
    }

    /// What the last checks of one synced folder left to remember.
    /// A file that cannot be read now is an error, not an empty memory:
    /// writing over it would forget the other folders.
    pub fn load_memory(folder: &Path, id: Uuid) -> io::Result<Memory> {
        Ok(memories(folder)?.remove(&id).unwrap_or_default())
    }

    pub fn save_memory(folder: &Path, id: Uuid, memory: Memory) -> io::Result<()> {
        let mut all = memories(folder)?;
        all.insert(id, memory);
        write(folder, MEMORY, &all)
    }

    /// Gives a folder just added what is held in this archive, and whether
    /// that was lost: taken off the list and added again, or added after a
    /// restore, it must not undo one either.
    pub fn inherit_holds(folder: &Path, id: Uuid) -> io::Result<()> {
        let mut memory = Memory::default();
        match read::<BTreeMap<Uuid, Memory>>(&folder.join(MEMORY)) {
            Err(error) if damaged(&error) => memory.lost = Some(Uuid::new_v4()),
            all => {
                for other in all?.into_values() {
                    memory.lost = memory.lost.or(other.lost);
                    for hold in other.holds {
                        if !memory.holds.iter().any(|own| own.version == hold.version) {
                            memory.holds.push(hold);
                        }
                    }
                }
            }
        }
        if memory == Memory::default() {
            return Ok(());
        }
        Self::save_memory(folder, id, memory)
    }

    /// Whether the synced folders were told of the restored `version`: what
    /// is kept for folders added later has every hold not lost.
    pub fn holds(folder: &Path, version: VersionId) -> io::Result<bool> {
        Ok(Self::load_memory(folder, Uuid::nil())?
            .holds
            .iter()
            .any(|hold| hold.version == version))
    }

    pub fn save_cache(folder: &Path, id: Uuid, cache: HashCache) -> io::Result<()> {
        let mut all = read::<BTreeMap<Uuid, HashCache>>(&folder.join(CACHE)).unwrap_or_default();
        all.insert(id, cache);
        write(folder, CACHE, &all)
    }
}

fn damaged(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
    )
}

/// What is remembered of every folder. A damaged file is started again, but
/// every folder knows it: the files held after a restore (#115) are no longer
/// known, and uploading them would undo it.
fn memories(folder: &Path) -> io::Result<BTreeMap<Uuid, Memory>> {
    match read(&folder.join(MEMORY)) {
        Err(error) if damaged(&error) => {
            let lost = Memory {
                lost: Some(Uuid::new_v4()),
                ..Memory::default()
            };
            Ok(SyncConfig::load(folder)?
                .folders
                .iter()
                .map(|folder| (folder.id, lost.clone()))
                .collect())
        }
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    #[error("the folder cannot be read")]
    Unreadable,
    #[error("links cannot be synced")]
    Link,
    #[error("the folder holds, or is inside, a folder GramVault uses")]
    Reserved,
    #[error("the folder holds, or is inside, a folder already synced")]
    Overlaps,
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// A canonical Windows path without its `\\?\` prefix, which File Explorer
/// does not open and nobody reads. Other paths are returned as they are.
fn plain(path: PathBuf) -> PathBuf {
    let Some(rest) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) else {
        return path;
    };
    match rest.strip_prefix(r"UNC\") {
        Some(share) => PathBuf::from(format!(r"\\{share}")),
        // Only a drive: other verbatim forms have no plain spelling.
        None if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        None => path,
    }
}

/// The folder to store for `source`, if it may be synced: not a link, not
/// overlapping `reserved` (GramVault's data, the File Explorer folders) or a
/// folder already synced.
pub fn check_source(
    source: &Path,
    reserved: &[PathBuf],
    folders: &[SyncFolder],
) -> Result<PathBuf, FolderError> {
    let metadata = fs::symlink_metadata(source).map_err(|_| FolderError::Unreadable)?;
    if crate::transfers::is_link(&metadata) {
        return Err(FolderError::Link);
    }
    if !source.is_absolute() || !metadata.is_dir() {
        return Err(FolderError::Unreadable);
    }
    let real = source.canonicalize().map_err(|_| FolderError::Unreadable)?;
    // A folder that does not exist cannot be canonical: compare it as given.
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if reserved.iter().any(|path| overlap(&real, &canonical(path))) {
        return Err(FolderError::Reserved);
    }
    if folders
        .iter()
        .any(|folder| overlap(&real, &canonical(&folder.source)))
    {
        return Err(FolderError::Overlaps);
    }
    Ok(plain(real))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(source: PathBuf) -> SyncFolder {
        SyncFolder {
            id: Uuid::from_u128(1),
            source,
            target: NodeId::new_random(),
            last_run: None,
            automatic: false,
            paused: None,
            error: None,
            exclude: Exclusions::default(),
        }
    }

    #[test]
    fn settings_and_hashes_survive_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(SyncConfig::load(dir.path()).unwrap(), SyncConfig::default());
        let config = SyncConfig {
            folders: vec![folder(dir.path().to_owned())],
        };
        config.save(dir.path()).unwrap();
        assert_eq!(SyncConfig::load(dir.path()).unwrap(), config);

        let id = Uuid::from_u128(1);
        let cache = HashCache::from([(
            "a/b.txt".to_owned(),
            CachedHash {
                size: 3,
                modified: 7,
                sha256: Hash256::from_bytes([9; 32]),
            },
        )]);
        SyncConfig::save_cache(dir.path(), id, cache.clone()).unwrap();
        assert_eq!(SyncConfig::load_cache(dir.path(), id), cache);
        assert!(SyncConfig::load_cache(dir.path(), Uuid::from_u128(2)).is_empty());
    }

    #[test]
    fn a_damaged_memory_is_told_to_every_folder_until_each_is_settled() {
        let dir = tempfile::tempdir().unwrap();
        let mut other = folder(dir.path().join("other"));
        other.id = Uuid::from_u128(2);
        let (one, two) = (Uuid::from_u128(1), other.id);
        SyncConfig {
            folders: vec![folder(dir.path().join("one")), other],
        }
        .save(dir.path())
        .unwrap();
        let load = |id| SyncConfig::load_memory(dir.path(), id).unwrap();
        assert!(load(one).lost.is_none(), "none written yet");
        for damaged in ["", "{", "[1]"] {
            fs::write(dir.path().join(MEMORY), damaged).unwrap();
            assert!(load(one).lost.is_some(), "{damaged:?}");
            assert!(load(two).lost.is_some(), "{damaged:?}");
        }
        // Settling one folder does not settle the other.
        SyncConfig::save_memory(dir.path(), one, Memory::default()).unwrap();
        assert!(load(one).lost.is_none());
        assert!(load(two).lost.is_some());

        // Written before the holds: nothing was lost.
        fs::write(
            dir.path().join(MEMORY),
            format!(r#"{{"{one}":{{"seen":{{}}}}}}"#),
        )
        .unwrap();
        assert_eq!(load(one), Memory::default());
    }

    #[test]
    fn settings_from_before_exclusions_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let old = r#"{"folders":[{"id":"00000000-0000-0000-0000-000000000001","source":"a","target":"00000000-0000-4000-8000-000000000002"}]}"#;
        fs::write(dir.path().join(CONFIG), old).unwrap();
        let config = SyncConfig::load(dir.path()).unwrap();
        assert_eq!(config.folders[0].exclude, Exclusions::default());
    }

    #[test]
    fn a_windows_path_is_stored_as_people_write_it() {
        for (given, stored) in [
            (r"\\?\C:\Users\Anna", r"C:\Users\Anna"),
            (r"\\?\UNC\nas\photos", r"\\nas\photos"),
            (r"\\?\Volume{1}\x", r"\\?\Volume{1}\x"),
            ("/home/anna", "/home/anna"),
        ] {
            assert_eq!(plain(PathBuf::from(given)), PathBuf::from(stored));
        }
    }

    #[test]
    fn folders_that_overlap_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["data", "pictures/holidays", "documents"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let reserved = [root.join("data")];
        let synced = [folder(root.join("pictures"))];
        let check = |path: PathBuf| check_source(&path, &reserved, &synced);
        assert_eq!(
            check(root.join("documents")),
            Ok(plain(root.join("documents")))
        );
        assert_eq!(check(root.join("data")), Err(FolderError::Reserved));
        assert_eq!(check(root.clone()), Err(FolderError::Reserved));
        assert_eq!(
            check(root.join("pictures/holidays")),
            Err(FolderError::Overlaps)
        );
        assert_eq!(check(root.join("missing")), Err(FolderError::Unreadable));
    }
}
