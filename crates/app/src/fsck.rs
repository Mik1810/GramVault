//! The local check and the space report of a vault (FEAT-02), as JSON for
//! the window and the CLI. The catalog part reads SQLite; the cached copies
//! are compared with the files on disk here, off the catalog thread.
use gramvault_catalog::fsck::{
    Amount, CachedBlob, CheckReport, EXAMPLES, Finding, Severity, SpaceReport,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io, path::Path};

fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(hasher.finalize().into())
}

/// Compares each verified cached copy with its file under `cache_root`: it
/// must exist with the recorded size and, when `deep`, the recorded SHA-256.
pub fn cache_findings(cache_root: &Path, cached: &[CachedBlob], deep: bool) -> Vec<Finding> {
    let (mut missing, mut size, mut hash) = (Vec::new(), Vec::new(), Vec::new());
    for blob in cached {
        let path = cache_root.join(&blob.path);
        match std::fs::metadata(&path) {
            Err(_) => missing.push(blob.blob_id.to_string()),
            Ok(meta) if !meta.is_file() || meta.len() != blob.size => {
                size.push(blob.blob_id.to_string())
            }
            Ok(_) if deep => {
                if sha256_file(&path).ok().as_ref() != Some(blob.sha256.as_bytes()) {
                    hash.push(blob.blob_id.to_string());
                }
            }
            Ok(_) => {}
        }
    }
    [
        // The app downloads the copy again: nothing is lost.
        ("cache_missing", Severity::Warning, missing),
        ("cache_size", Severity::Error, size),
        ("cache_hash", Severity::Error, hash),
    ]
    .into_iter()
    .filter(|(_, _, found)| !found.is_empty())
    .map(|(code, severity, found)| Finding {
        code,
        severity,
        count: found.len() as u64,
        examples: found.into_iter().take(EXAMPLES).collect(),
    })
    .collect()
}

fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    }
}

/// The check as JSON: totals, the problems found, and whether any is an error.
pub fn check_json(report: &CheckReport, cache: Vec<Finding>, deep: bool) -> Value {
    let findings: Vec<Finding> = report.findings.iter().cloned().chain(cache).collect();
    let count = |kind: Severity| {
        findings
            .iter()
            .filter(|finding| finding.severity == kind)
            .count()
    };
    json!({
        "ok": count(Severity::Error) == 0,
        "errors": count(Severity::Error),
        "warnings": count(Severity::Warning),
        "deep": deep,
        "head_seq": report.head_seq,
        "folders": report.folders,
        "files": report.files,
        "versions": report.versions,
        "contents": report.contents,
        "events": report.events,
        "cached": report.cached.len(),
        "findings": findings.iter().map(|finding| json!({
            "code": finding.code,
            "severity": severity(finding.severity),
            "count": finding.count,
            "examples": finding.examples,
        })).collect::<Vec<_>>(),
    })
}

fn amount(amount: Amount) -> Value {
    json!({ "count": amount.count, "bytes": amount.bytes })
}

/// The space report as JSON, with what deduplication saves.
pub fn space_json(space: &SpaceReport) -> Value {
    json!({
        "files": amount(space.files),
        "contents": amount(space.contents),
        "deduplicated_bytes": space.files.bytes.saturating_sub(space.contents.bytes),
        "trash": amount(space.trash),
        "old_versions": amount(space.old_versions),
        "unused": amount(space.unused),
        "channel_bytes": space.channel_bytes,
        "cache": { "count": space.cache.count, "bytes": space.cache.bytes, "pinned": space.cache_pinned },
        "largest": space.largest.iter().map(|file| json!({
            "node_id": file.node_id,
            "name": file.name,
            "bytes": file.size,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gramvault_domain::{BlobId, Hash256};

    fn cached(dir: &Path, name: &str, bytes: &[u8], record: &[u8]) -> CachedBlob {
        std::fs::create_dir_all(dir.join("blobs")).unwrap();
        std::fs::write(dir.join("blobs").join(name), bytes).unwrap();
        CachedBlob {
            blob_id: BlobId::new_random(),
            path: format!("blobs/{name}"),
            size: record.len() as u64,
            sha256: Hash256::from_bytes(Sha256::digest(record).into()),
        }
    }

    #[test]
    fn cached_copies_are_checked_for_presence_size_and_on_request_content() {
        let dir = tempfile::tempdir().unwrap();
        let good = cached(dir.path(), "good", b"hello", b"hello");
        let changed = cached(dir.path(), "changed", b"jello", b"hello");
        let short = cached(dir.path(), "short", b"hell", b"hello");
        let mut gone = cached(dir.path(), "gone", b"x", b"x");
        gone.path = "blobs/absent".into();
        let all = [good, changed.clone(), short.clone(), gone.clone()];

        let quick = cache_findings(dir.path(), &all, false);
        let codes = |found: &[Finding]| {
            found
                .iter()
                .map(|f| (f.code, f.examples.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            codes(&quick),
            [
                ("cache_missing", vec![gone.blob_id.to_string()]),
                ("cache_size", vec![short.blob_id.to_string()]),
            ]
        );
        let deep = cache_findings(dir.path(), &all, true);
        assert_eq!(deep.len(), 3);
        assert_eq!(deep[2].code, "cache_hash");
        assert_eq!(deep[2].examples, [changed.blob_id.to_string()]);
    }

    #[test]
    fn the_json_reports_errors_warnings_and_deduplication() {
        let report = CheckReport {
            head_seq: 4,
            folders: 1,
            files: 2,
            versions: 2,
            contents: 1,
            events: 4,
            findings: vec![Finding {
                code: "read_only",
                severity: Severity::Warning,
                count: 1,
                examples: vec!["event_fork".into()],
            }],
            cached: vec![],
        };
        let value = check_json(&report, vec![], false);
        assert_eq!(value["ok"], true);
        assert_eq!(
            (value["errors"].clone(), value["warnings"].clone()),
            (json!(0), json!(1))
        );
        assert_eq!(value["findings"][0]["severity"], "warning");
        let broken = Finding {
            code: "cache_size",
            severity: Severity::Error,
            count: 1,
            examples: vec![],
        };
        assert_eq!(check_json(&report, vec![broken], true)["ok"], false);

        let space = SpaceReport {
            files: Amount {
                count: 3,
                bytes: 120,
            },
            contents: Amount {
                count: 2,
                bytes: 110,
            },
            trash: Amount::default(),
            old_versions: Amount::default(),
            unused: Amount::default(),
            channel_bytes: 110,
            cache: Amount::default(),
            cache_pinned: 0,
            largest: vec![],
        };
        assert_eq!(space_json(&space)["deduplicated_bytes"], 10);
    }
}
