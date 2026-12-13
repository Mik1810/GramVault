//! The local check and the space report of a vault (FEAT-02), as JSON for
//! the window and the CLI. Both read only the catalog.
use gramvault_catalog::fsck::{Amount, CheckReport, Finding, Severity, SpaceReport};
use serde_json::{Value, json};

fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    }
}

/// The check as JSON: totals, the problems found, and whether any is an error.
pub fn check_json(report: &CheckReport) -> Value {
    let findings: &[Finding] = &report.findings;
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
        "head_seq": report.head_seq,
        "folders": report.folders,
        "files": report.files,
        "versions": report.versions,
        "contents": report.contents,
        "events": report.events,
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

    #[test]
    fn the_json_reports_errors_warnings_and_deduplication() {
        let warning = Finding {
            code: "read_only",
            severity: Severity::Warning,
            count: 1,
            examples: vec!["event_fork".into()],
        };
        let mut report = CheckReport {
            head_seq: 4,
            folders: 1,
            files: 2,
            versions: 2,
            contents: 1,
            events: 4,
            findings: vec![warning],
        };
        let value = check_json(&report);
        assert_eq!(value["ok"], true);
        assert_eq!(
            (value["errors"].clone(), value["warnings"].clone()),
            (json!(0), json!(1))
        );
        assert_eq!(value["findings"][0]["severity"], "warning");
        report.findings.push(Finding {
            code: "file_without_copy",
            severity: Severity::Error,
            count: 1,
            examples: vec![],
        });
        assert_eq!(check_json(&report)["ok"], false);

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
            largest: vec![],
        };
        assert_eq!(space_json(&space)["deduplicated_bytes"], 10);
    }
}
