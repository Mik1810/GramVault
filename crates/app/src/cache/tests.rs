use super::*;
use sha2::{Digest, Sha256};

struct Bed {
    dir: tempfile::TempDir,
    out: PathBuf,
}

impl Bed {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        Self { dir, out }
    }

    /// Places `bytes`, rebuilt in `dir`, as `name`.
    fn place_in(
        &self,
        dir: &Path,
        bytes: &[u8],
        name: &str,
        conflict: Conflict,
    ) -> Result<ExportOutcome, CacheError> {
        let assembly = extended(dir)
            .unwrap()
            .join(format!(".gramvault-{}.part", uuid::Uuid::new_v4()));
        fs::write(&assembly, bytes).unwrap();
        let name = LogicalName::new(name).unwrap();
        let name = validated_name(&name)?;
        let verified = verify(&assembly, expected(bytes), &Stop::default())?;
        place(&assembly, dir, name, conflict, &verified, false)
    }

    fn place(
        &self,
        bytes: &[u8],
        name: &str,
        conflict: Conflict,
    ) -> Result<ExportOutcome, CacheError> {
        self.place_in(&self.out, bytes, name, conflict)
    }
}

fn expected(bytes: &[u8]) -> (u64, Hash256) {
    (
        bytes.len() as u64,
        Hash256::from_bytes(Sha256::digest(bytes).into()),
    )
}

/// Files left behind by a download (temporary `.gramvault-*.part` files).
fn leftovers(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".gramvault-")
        })
        .count()
}

#[test]
fn wrong_bytes_are_deleted_and_never_take_the_name() {
    let bed = Bed::new();
    for bytes in [&b"01234"[..], b"0123456789abc", b"9876543210"] {
        let assembly = bed.out.join(".gramvault-x.part");
        fs::write(&assembly, bytes).unwrap();
        let result = verify(&assembly, expected(b"0123456789"), &Stop::default());
        assert!(matches!(result, Err(CacheError::Corrupt)), "{result:?}");
    }
    assert_eq!(fs::read_dir(&bed.out).unwrap().count(), 0);
}

/// A moment can pass between the last reading and the name.
#[test]
fn bytes_changed_after_their_check_never_take_the_name() {
    let bed = Bed::new();
    let assembly = bed.out.join(".gramvault-x.part");
    fs::write(&assembly, b"0123456789").unwrap();
    let verified = verify(&assembly, expected(b"0123456789"), &Stop::default()).unwrap();
    fs::write(&assembly, b"01234567890").unwrap();
    let result = place(
        &assembly,
        &bed.out,
        "b.bin",
        Conflict::Rename,
        &verified,
        true,
    );
    assert!(matches!(result, Err(CacheError::Corrupt)), "{result:?}");
    assert_eq!(fs::read_dir(&bed.out).unwrap().count(), 0);
}

#[test]
fn clear_removes_partial_downloads_and_retired_copies() {
    let bed = Bed::new();
    let root = bed.dir.path().join("cache");
    let area = DownloadArea::open(&root).unwrap();
    let blob = BlobId::new_random();
    fs::write(area.partial_path(blob), b"half").unwrap();
    for (dir, file) in [("blobs", "one"), ("quarantine", "two")] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join(file), b"old copy").unwrap();
    }
    assert_eq!(area.clear().unwrap(), 3);
    assert_eq!(fs::read_dir(root.join("partial")).unwrap().count(), 0);
    assert!(!root.join("blobs").exists());
    assert!(!root.join("quarantine").exists());
    assert_eq!(area.clear().unwrap(), 0);
}

#[test]
fn placing_never_loses_an_existing_destination() {
    let bed = Bed::new();
    let target = bed.out.join("report.txt");
    fs::write(&target, b"existing").unwrap();
    let skipped = bed
        .place(b"new content", "report.txt", Conflict::Skip)
        .unwrap();
    assert_eq!(skipped, ExportOutcome::Skipped(target.clone()));
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    let renamed = bed
        .place(b"new content", "report.txt", Conflict::Rename)
        .unwrap();
    assert_eq!(
        renamed,
        ExportOutcome::Written(bed.out.join("report (1).txt"))
    );
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    let replaced = bed
        .place(b"new content", "report.txt", Conflict::Replace)
        .unwrap();
    assert_eq!(replaced, ExportOutcome::Written(target.clone()));
    assert_eq!(fs::read(&target).unwrap(), b"new content");
    // A destination that cannot be replaced (here: a directory) survives.
    let blocked = bed.out.join("blocked.txt");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("inside"), b"keep").unwrap();
    let result = bed.place(b"new content", "blocked.txt", Conflict::Replace);
    assert!(matches!(result, Err(CacheError::Io)));
    assert_eq!(fs::read(blocked.join("inside")).unwrap(), b"keep");
    assert_eq!(leftovers(&bed.out), 0, "temporary files are removed");
    for bad in ["CON.txt", "name.", "a:b"] {
        let result = bed.place(b"x", bad, Conflict::Skip);
        assert!(matches!(result, Err(CacheError::InvalidName)), "{bad}");
    }
}

#[test]
fn a_kept_assembly_survives_a_taken_name() {
    let bed = Bed::new();
    fs::write(bed.out.join("a.txt"), b"someone else").unwrap();
    let assembly = bed.out.join(".gramvault-job.part");
    fs::write(&assembly, b"queued").unwrap();
    let verified = verify(&assembly, expected(b"queued"), &Stop::default()).unwrap();
    let outcome = place(
        &assembly,
        &bed.out,
        "a.txt",
        Conflict::Skip,
        &verified,
        true,
    )
    .unwrap();
    assert_eq!(outcome, ExportOutcome::Skipped(bed.out.join("a.txt")));
    assert_eq!(fs::read(&assembly).unwrap(), b"queued");
}

#[test]
fn a_numbered_name_is_shortened_without_overwriting_either_copy() {
    let bed = Bed::new();
    let name = format!("{}.pdf", "a".repeat(251));
    let original = bed.out.join(&name);
    let occupied = bed.out.join(format!("{} (1).pdf", "a".repeat(247)));
    let expected = bed.out.join(format!("{} (2).pdf", "a".repeat(247)));
    fs::write(&original, b"existing").unwrap();
    fs::write(&occupied, b"previous copy").unwrap();
    assert_eq!(
        bed.place(b"downloaded", &name, Conflict::Rename).unwrap(),
        ExportOutcome::Written(expected.clone())
    );
    assert_eq!(fs::read(original).unwrap(), b"existing");
    assert_eq!(fs::read(occupied).unwrap(), b"previous copy");
    assert_eq!(fs::read(expected).unwrap(), b"downloaded");
    assert_eq!(leftovers(&bed.out), 0);
}

/// Real Windows: a file another program holds open without sharing it (as
/// an editor does) is never replaced or lost; "Download" (Rename) and Skip
/// never touch it. On Linux this is only simulated with a directory.
#[cfg(windows)]
#[test]
fn a_destination_held_open_by_another_program_is_kept_intact() {
    use std::os::windows::fs::OpenOptionsExt;
    let bed = Bed::new();
    let target = bed.out.join("report.txt");
    fs::write(&target, b"existing").unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&target)
        .unwrap();
    let replaced = bed.place(b"new content", "report.txt", Conflict::Replace);
    assert!(matches!(replaced, Err(CacheError::Io)), "{replaced:?}");
    assert_eq!(
        bed.place(b"new content", "report.txt", Conflict::Rename)
            .unwrap(),
        ExportOutcome::Written(bed.out.join("report (1).txt"))
    );
    assert_eq!(
        bed.place(b"new content", "report.txt", Conflict::Skip)
            .unwrap(),
        ExportOutcome::Skipped(target.clone())
    );
    drop(held);
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    assert_eq!(
        fs::read(bed.out.join("report (1).txt")).unwrap(),
        b"new content"
    );
    assert_eq!(leftovers(&bed.out), 0, "temporary files are removed");
}

/// Real Windows: a destination deeper than the classic 260-character limit.
#[cfg(windows)]
#[test]
fn places_into_a_folder_beyond_the_260_character_limit() {
    let bed = Bed::new();
    let mut out = bed.dir.path().join("long");
    while out.as_os_str().len() < 300 {
        out.push("cartella con un nome abbastanza lungo");
    }
    fs::create_dir_all(&out).unwrap();
    let ExportOutcome::Written(written) = bed
        .place_in(
            &out,
            b"deep bytes",
            "documento con un nome lungo anche lui.txt",
            Conflict::Rename,
        )
        .unwrap()
    else {
        panic!("not written");
    };
    assert!(written.as_os_str().len() > 300);
    assert_eq!(fs::read(&written).unwrap(), b"deep bytes");
    assert_eq!(leftovers(&out), 0);
}

/// Real Windows: a directory junction (made without administrator rights)
/// is refused as a download destination; nothing is written where it points.
#[cfg(windows)]
#[test]
fn a_junction_is_refused_as_a_destination() {
    let bed = Bed::new();
    let elsewhere = bed.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let link = bed.dir.path().join("link");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&elsewhere)
        .output()
        .unwrap();
    assert!(made.status.success(), "mklink /J failed");
    assert!(matches!(
        usable_dir(&link),
        Err(CacheError::InvalidDestination)
    ));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}
