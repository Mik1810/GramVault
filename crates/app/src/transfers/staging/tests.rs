use super::*;

#[test]
fn streams_a_multi_buffer_file_and_reopens_the_published_copy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("staging");
    fs::create_dir(&root).unwrap();
    let stager = Stager::new(
        root.clone(),
        8 * BUFFER_BYTES as u64,
        0,
        8 * BUFFER_BYTES as u64,
    )
    .unwrap();
    let source = temp.path().join("source.bin");
    let mut file = File::create(&source).unwrap();
    let block = vec![42; BUFFER_BYTES];
    let mut hash = Sha256::new();
    for _ in 0..3 {
        file.write_all(&block).unwrap();
        hash.update(&block);
    }
    drop(file);
    let id = OperationId::new_random();
    fs::write(root.join(format!("{id}.part")), b"interrupted copy").unwrap();
    let staged = stager.prepare(id, &source).unwrap();
    assert_eq!(staged.size, 3 * BUFFER_BYTES as u64);
    assert_eq!(staged.sha256, Hash256::from_bytes(hash.finalize().into()));
    assert!(!root.join(format!("{id}.part")).exists());
    fs::remove_file(&source).unwrap();
    assert_eq!(stager.prepare(id, &source).unwrap(), staged);
    stager.verify(id, &staged).unwrap();
}

#[test]
fn rejects_limits_and_changes_after_the_source_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("staging");
    fs::create_dir(&root).unwrap();
    let source = temp.path().join("source.bin");
    fs::write(&source, b"data").unwrap();
    assert_eq!(
        Stager::new(root.clone(), 3, 0, 9)
            .unwrap()
            .preflight(&source),
        Err(StagingError::Budget)
    );
    assert_eq!(
        Stager::new(root.clone(), 9, 0, 3)
            .unwrap()
            .preflight(&source),
        Err(StagingError::Budget)
    );
    assert_eq!(
        Stager::new(root, 9, u64::MAX, 9)
            .unwrap()
            .preflight(&source),
        Err(StagingError::Budget)
    );
    assert_eq!(
        stream(&mut &b"longer"[..], &mut io::sink(), 4),
        Err(StagingError::SourceChanged)
    );
    assert_eq!(
        stream(&mut &b"short"[..], &mut io::sink(), 9),
        Err(StagingError::SourceChanged)
    );
    let before = fs::symlink_metadata(&source).unwrap();
    fs::write(&source, b"new bytes").unwrap();
    assert!(!same_snapshot(
        &before,
        &fs::symlink_metadata(source).unwrap()
    ));
}

#[cfg(unix)]
#[test]
fn never_reads_through_a_symlink_source_or_ancestor() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("source");
    fs::write(&file, b"data").unwrap();
    let alias = temp.path().join("alias");
    symlink(&file, &alias).unwrap();
    assert!(matches!(
        open_regular(&alias),
        Err(StagingError::InvalidSource)
    ));
    let parent = temp.path().join("parent");
    symlink(temp.path(), &parent).unwrap();
    assert!(matches!(
        open_regular(&parent.join("source")),
        Err(StagingError::InvalidSource)
    ));
}
