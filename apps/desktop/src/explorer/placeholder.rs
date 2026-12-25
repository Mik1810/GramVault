//! Which version of a file a placeholder holds (#119). Its identity names
//! the archive, the node and the version; the content handed to Windows is
//! that version's, so identity and content always agree and following the
//! catalog needs no dates and no reading. Placeholders of GramVault 1.8 and
//! earlier do not say the version: their content is compared once.
use super::open_for_sync;
use gramvault_app::mirror::{self, Item};
use gramvault_domain::{NodeId, VaultId, VersionId};
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::CloudFilters::*;
use windows::Win32::Storage::FileSystem::*;

/// What a placeholder is, kept by Windows with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    pub vault: VaultId,
    pub node: NodeId,
    /// The version of a file and its size; None for a folder and for the
    /// files of GramVault 1.8 and earlier.
    pub content: Option<(VersionId, u64)>,
}

impl Identity {
    pub fn of(vault: VaultId, item: &Item) -> Self {
        Self {
            vault,
            node: item.id,
            content: item.version.map(|version| (version, item.size)),
        }
    }

    /// Archive and node, then version and size.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(56);
        bytes.extend_from_slice(self.vault.as_uuid().as_bytes());
        bytes.extend_from_slice(self.node.as_bytes());
        if let Some((version, size)) = self.content {
            bytes.extend_from_slice(version.as_bytes());
            bytes.extend_from_slice(&size.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 32 && bytes.len() != 56 {
            return None;
        }
        let id = |from: usize| uuid::Uuid::from_slice(&bytes[from..from + 16]).ok();
        let content = match bytes.len() {
            56 => Some((
                VersionId::from_uuid(id(32)?).ok()?,
                u64::from_le_bytes(bytes[48..].try_into().ok()?),
            )),
            _ => None,
        };
        Some(Self {
            vault: VaultId::from_uuid(id(0)?).ok()?,
            node: NodeId::from_uuid(id(16)?).ok()?,
            content,
        })
    }
}

/// How following the archive went for one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// It is the archive's.
    Done,
    /// Written here: it is to be uploaded.
    Changed,
    /// Its content must be read to know, or it is open or not there yet:
    /// tried again at the next looks.
    Waiting,
}

/// Makes the file at `full` hold the version the archive has. Never touches
/// one changed here. With `read` its content may be read, to compare it;
/// but a file a rename just put there waits for the archive to know.
pub fn settle(vault: VaultId, item: &Item, full: &Path, read: bool) -> Settled {
    let Some(state) = state(full) else {
        return Settled::Waiting;
    };
    if !state.placeholder {
        return compare(vault, item, full, state.size, read);
    }
    let Ok(known) = hold_to_look(full).and_then(|file| known(&file)) else {
        return Settled::Waiting;
    };
    let same_node = known
        .identity
        .is_some_and(|known| (known.vault, known.node) == (vault, item.id));
    if !state.in_sync {
        if !same_node && !state.on_disk {
            // Renamed over this one, and nothing of it is here to compare.
            if read {
                return Settled::Waiting;
            }
        } else if !same_node || !known.untouched(&state) {
            // Another file put in the place of this one is a change to it.
            return compare(vault, item, full, state.size, read);
        }
    }
    let current = known.identity == Some(Identity::of(vault, item)) && state.size == item.size;
    if current && state.in_sync {
        return Settled::Done;
    }
    let unnamed = known.identity.is_some_and(|known| known.content.is_none());
    if same_node && unnamed && state.on_disk && state.size == item.size {
        // Free to be replaced too, before reading all of it.
        if !read || hold(full, 0).is_err() {
            return Settled::Waiting;
        }
        match adopt(vault, item, full) {
            Adopted::Same => return Settled::Done,
            Adopted::Busy => return Settled::Waiting,
            Adopted::Different => {}
        }
    }
    let result = if current {
        // Only renamed: what it holds is already right.
        hold(full, FILE_SHARE_READ.0).and_then(|file| mark_untouched(&file, &state))
    } else {
        replace(vault, item, full)
    };
    match result {
        Ok(()) => Settled::Done,
        Err(_) => Settled::Waiting,
    }
}

/// For a file written here, or put here by a program: the archive may hold
/// the same content already, just uploaded from this folder.
fn compare(vault: VaultId, item: &Item, full: &Path, size: u64, read: bool) -> Settled {
    if size != item.size || item.sha256.is_none() {
        return Settled::Changed;
    }
    if !read {
        return Settled::Waiting;
    }
    match adopt(vault, item, full) {
        Adopted::Same => Settled::Done,
        Adopted::Different => Settled::Changed,
        Adopted::Busy => Settled::Waiting,
    }
}

/// True when the file at `full` holds something the archive may not have.
/// Windows drops the "in sync" mark for a mere rename too: that is no change.
pub fn written_here(vault: VaultId, node: NodeId, full: &Path) -> bool {
    let Some(state) = state(full) else {
        return false;
    };
    if !state.placeholder {
        return true;
    }
    !state.in_sync
        && state.on_disk
        && !hold_to_look(full)
            .and_then(|file| known(&file))
            .is_ok_and(|known| {
                known
                    .identity
                    .is_some_and(|known| (known.vault, known.node) == (vault, node))
                    && known.untouched(&state)
            })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adopted {
    /// It holds the archive's content, and is now its placeholder, in sync.
    Same,
    Different,
    /// Open in another application.
    Busy,
}

/// Compares the file with the archive's content and, when they are the same,
/// makes it the item's placeholder. Programs can use the file meanwhile: one
/// written to is left for the next look.
pub fn adopt(vault: VaultId, item: &Item, full: &Path) -> Adopted {
    let Ok(before) = hold_to_look(full).and_then(|file| stamp(&file)) else {
        return Adopted::Busy;
    };
    if !item
        .sha256
        .is_some_and(|sha256| mirror::same_content(full, item.size, sha256))
    {
        return Adopted::Different;
    }
    let Ok(file) = hold(full, FILE_SHARE_READ.0) else {
        return Adopted::Busy;
    };
    if stamp(&file).ok() != Some(before) {
        return Adopted::Busy;
    }
    let identity = Identity::of(vault, item).encode();
    let result = if state(full).is_some_and(|state| state.placeholder) {
        update(&file, &identity)
    } else {
        convert(&file, &identity)
    };
    if let Err(error) = result {
        eprintln!("gramvault explorer: a file could not be marked as in sync: {error}");
    }
    Adopted::Same
}

/// Size and the time of the last change of any kind, which Windows keeps and
/// a copy does not carry along: another when the file was written, or
/// replaced by another file.
fn stamp(file: &File) -> io::Result<(u64, i64)> {
    let mut info = FILE_BASIC_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of_val(&info) as u32,
        )
    }
    .map_err(io::Error::other)?;
    Ok((file.metadata()?.len(), info.ChangeTime))
}

/// Makes a folder of the user's the placeholder of `node`, in sync.
pub fn adopt_folder(vault: VaultId, node: NodeId, full: &Path) -> io::Result<()> {
    let identity = Identity {
        vault,
        node,
        content: None,
    };
    convert(&open_for_sync(full, true)?, &identity.encode())
}

/// The placeholder at `full` goes, unless it was changed here or a program
/// has it open, and the item's takes its place. Not updated in place: when
/// the size changes Windows goes on asking for the bytes of the old one.
fn replace(vault: VaultId, item: &Item, full: &Path) -> io::Result<()> {
    let kept = hold_to_look(full).and_then(|file| known(&file))?.pin == CF_PIN_STATE_PINNED;
    discard(None, full)?;
    super::create(vault, full, item).or_else(|_| super::create(vault, full, item))?;
    if kept {
        // "Always keep on this device" stays: the next look downloads it.
        pin(&open_for_sync(full, false)?, CF_PIN_STATE_PINNED)?;
    }
    Ok(())
}

/// Gives back the "in sync" mark to a file only renamed. Asked again of the
/// file now held: it may have been written since.
fn mark_untouched(file: &File, state: &State) -> io::Result<()> {
    let size = file.metadata()?.len();
    if size != state.size || !known(file)?.untouched(state) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    unsafe {
        CfSetInSyncState(
            HANDLE(file.as_raw_handle()),
            CF_IN_SYNC_STATE_IN_SYNC,
            CF_SET_IN_SYNC_FLAG_NONE,
            None,
        )
    }
    .map_err(io::Error::other)
}

/// Removes the content of a file from this PC, as "Free up space" asks: it
/// stays, only online. Fails, for another try, while a program has it open or
/// when it does not hold the archive's version, unchanged and in sync.
pub fn free(vault: VaultId, item: &Item, full: &Path) -> io::Result<()> {
    let file = hold(full, 0)?;
    // Asked of the file now held: nobody can write to it any more.
    let size = file.metadata()?.len();
    let known = known(&file)?;
    if known.pin != CF_PIN_STATE_UNPINNED {
        // The user has changed idea meanwhile.
        return Ok(());
    }
    if known.on_disk > 0 {
        if known.identity != Some(Identity::of(vault, item))
            || !known.in_sync
            || known.modified != 0
            || size != item.size
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        unsafe {
            CfDehydratePlaceholder(
                HANDLE(file.as_raw_handle()),
                0,
                -1,
                CF_DEHYDRATE_FLAG_NONE,
                None,
            )
        }
        .map_err(io::Error::other)?;
    }
    // Done: opened from now on, it stays on this PC.
    pin(&file, CF_PIN_STATE_UNSPECIFIED)
}

/// Forgets that the file or folder was asked to be only online.
pub fn forget_free(full: &Path) -> io::Result<()> {
    let file = hold_to_mark(full)?;
    if known(&file)?.pin != CF_PIN_STATE_UNPINNED {
        return Ok(());
    }
    pin(&file, CF_PIN_STATE_UNSPECIFIED)
}

/// What the file stands for, when the user wants it always on this PC and it
/// is not all here yet.
pub fn to_keep(full: &Path) -> io::Result<Option<Identity>> {
    let known = known(&hold_to_look(full)?)?;
    Ok(known.identity.filter(|identity| {
        known.pin == CF_PIN_STATE_PINNED
            && identity
                .content
                .is_none_or(|(_, size)| known.on_disk < size as i64)
    }))
}

/// Has Windows ask for the content of a file to keep, and waits for it.
/// False when it is no longer the one to keep.
pub fn fill(full: &Path, identity: &Identity) -> io::Result<bool> {
    let file = hold_to_mark(full)?;
    let known = known(&file)?;
    if known.pin != CF_PIN_STATE_PINNED || known.identity.as_ref() != Some(identity) {
        return Ok(false);
    }
    unsafe {
        CfHydratePlaceholder(
            HANDLE(file.as_raw_handle()),
            0,
            -1,
            CF_HYDRATE_FLAG_NONE,
            None,
        )
    }
    .map_err(io::Error::other)?;
    Ok(true)
}

/// Opens a file or folder to change its mark, while anybody uses it.
fn hold_to_mark(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0 | WRITE_DAC.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
}

fn pin(file: &File, state: CF_PIN_STATE) -> io::Result<()> {
    unsafe {
        CfSetPinState(
            HANDLE(file.as_raw_handle()),
            state,
            CF_SET_PIN_FLAG_NONE,
            None,
        )
    }
    .map_err(io::Error::other)
}

fn update(file: &File, identity: &[u8]) -> io::Result<()> {
    unsafe {
        CfUpdatePlaceholder(
            HANDLE(file.as_raw_handle()),
            None,
            Some(identity.as_ptr() as *const c_void),
            identity.len() as u32,
            None,
            CF_UPDATE_FLAG_MARK_IN_SYNC,
            None,
            None,
        )
    }
    .map_err(io::Error::other)
}

fn convert(file: &File, identity: &[u8]) -> io::Result<()> {
    unsafe {
        CfConvertToPlaceholder(
            HANDLE(file.as_raw_handle()),
            Some(identity.as_ptr() as *const c_void),
            identity.len() as u32,
            CF_CONVERT_FLAG_MARK_IN_SYNC,
            None,
            None,
        )
    }
    .map_err(io::Error::other)
}

fn hold_to_look(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .open(path)
}

/// Opens the file to change what Windows knows of it, letting the others
/// only `share` it meanwhile: fails while one has it open otherwise. Asking to
/// write data is refused by a read-only file, asking to read it makes Windows
/// download it; asking to delete it does neither, and makes `share` count.
fn hold(path: &Path, share: u32) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0 | WRITE_DAC.0)
        .share_mode(share)
        .open(path)
}

/// Deletes the file of `node`, gone from the archive, unless something was
/// written to it here or it is another's; fails while a program has it open.
/// With no `node`, any file of GramVault's.
pub fn discard(node: Option<NodeId>, full: &Path) -> io::Result<()> {
    let Some(mut state) = state(full).filter(|state| state.placeholder) else {
        return Ok(());
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(0)
        .open(full)?;
    // Asked of the file now held: nobody can write to it any more.
    state.size = file.metadata()?.len();
    let known = known(&file)?;
    let same = known
        .identity
        .is_some_and(|known| node.is_none_or(|node| known.node == node));
    if !same || !(known.in_sync || known.untouched(&state)) {
        return Ok(());
    }
    let how = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            &how as *const _ as *const c_void,
            std::mem::size_of_val(&how) as u32,
        )
    }
    .map_err(io::Error::other)
}

struct State {
    placeholder: bool,
    in_sync: bool,
    /// All its content is on this PC: reading it downloads nothing.
    on_disk: bool,
    size: u64,
}

/// From the folder listing: nothing is opened or downloaded. None for a
/// folder, or when nothing is there.
fn state(path: &Path) -> Option<State> {
    let mut found = None;
    super::find(path, |data| {
        if data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return;
        }
        let state = unsafe {
            CfGetPlaceholderStateFromAttributeTag(data.dwFileAttributes, data.dwReserved0)
        };
        let has = |flag: CF_PLACEHOLDER_STATE| state.0 & flag.0 != 0;
        found = Some(State {
            placeholder: has(CF_PLACEHOLDER_STATE_PLACEHOLDER),
            in_sync: has(CF_PLACEHOLDER_STATE_IN_SYNC),
            on_disk: !has(CF_PLACEHOLDER_STATE_PARTIAL)
                && !has(CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK),
            size: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
        });
    });
    found
}

struct Known {
    identity: Option<Identity>,
    pin: CF_PIN_STATE,
    in_sync: bool,
    /// Bytes on this PC.
    on_disk: i64,
    /// Bytes written here since it was last in sync.
    modified: i64,
}

impl Known {
    /// It holds what GramVault put there, nothing written here. For a file
    /// without a version only when its content is not on this PC: a file made
    /// shorter has no byte written either.
    fn untouched(&self, state: &State) -> bool {
        self.modified == 0
            && match self.identity.and_then(|identity| identity.content) {
                Some((_, size)) => size == state.size,
                None => !state.on_disk,
            }
    }
}

/// What the placeholder says of itself; its content is not touched.
fn known(file: &File) -> io::Result<Known> {
    // u64s for the alignment of the structure; an identity is 56 bytes.
    let mut buffer = [0u64; 32];
    let mut length = 0u32;
    unsafe {
        CfGetPlaceholderInfo(
            HANDLE(file.as_raw_handle()),
            CF_PLACEHOLDER_INFO_STANDARD,
            buffer.as_mut_ptr() as *mut c_void,
            std::mem::size_of_val(&buffer) as u32,
            Some(&mut length),
        )
    }
    .map_err(io::Error::other)?;
    let info = unsafe { &*(buffer.as_ptr() as *const CF_PLACEHOLDER_STANDARD_INFO) };
    let start = std::mem::offset_of!(CF_PLACEHOLDER_STANDARD_INFO, FileIdentity);
    let bytes = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr() as *const u8, std::mem::size_of_val(&buffer))
    };
    Ok(Known {
        identity: bytes
            .get(start..start + info.FileIdentityLength as usize)
            .and_then(Identity::decode),
        pin: info.PinState,
        in_sync: info.InSyncState == CF_IN_SYNC_STATE_IN_SYNC,
        on_disk: info.OnDiskDataSize,
        modified: info.ModifiedDataSize,
    })
}

/// Renames without ever replacing what is at `to`: a file there may hold
/// changes not uploaded yet.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    unsafe {
        MoveFileExW(
            &super::api_path(from),
            &super::api_path(to),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(io::Error::other)
}

#[cfg(test)]
pub mod tests;
