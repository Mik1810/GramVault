use gramvault_domain::{
    errors::{ExportReason, NameReason},
    names::*,
    *,
};
use std::str::FromStr;

#[test]
fn role_ids_preserve_sixteen_bytes_and_require_canonical_text() {
    let text = "12345678-1234-4234-8234-123456789abc";
    macro_rules! check {
        ($ty:ty) => {{
            let id = <$ty>::from_str(text).unwrap();
            assert_eq!(id.to_string(), text);
            assert_eq!(<$ty>::from_bytes(id.into_bytes()).unwrap(), id);
            assert_eq!(std::mem::size_of::<$ty>(), 16);
            assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{text}\""));
            assert_eq!(
                serde_json::from_str::<$ty>(&format!("\"{text}\"")).unwrap(),
                id
            );
            for invalid in [
                text.to_uppercase(),
                text.replace('-', ""),
                "00000000-0000-0000-0000-000000000000".into(),
                "ffffffff-ffff-ffff-ffff-ffffffffffff".into(),
            ] {
                assert!(invalid.parse::<$ty>().is_err());
                assert!(serde_json::from_str::<$ty>(&format!("\"{invalid}\"")).is_err());
            }
        }};
    }
    check!(VaultId);
    check!(NodeId);
    check!(BlobId);
    check!(VersionId);
    check!(OperationId);
    check!(EventId);
    check!(WriterId);
}

#[test]
fn digest_and_revision_storage_boundaries_are_strict() {
    let hash = Hash256::from_bytes([0xab; 32]);
    assert_eq!(hash.to_string(), "ab".repeat(32));
    assert_eq!(hash.to_string().parse::<Hash256>().unwrap(), hash);
    assert_eq!(std::mem::size_of::<Hash256>(), 32);
    assert_eq!(hash.into_bytes(), [0xab; 32]);
    for text in [
        "AB".repeat(32),
        "ab".repeat(31),
        "zz".repeat(32),
        "é".repeat(32),
    ] {
        assert!(text.parse::<Hash256>().is_err());
    }
    assert!(Revision::new(0).is_err());
    assert!(Revision::new(i64::MAX as u64 + 1).is_err());
    let node = NodeId::new_random();
    assert_eq!(Revision::ONE.next(node).unwrap().get(), 2);
    assert!(Revision::new(i64::MAX as u64).unwrap().next(node).is_err());
    for text in ["0", "-1", "1.0", "9223372036854775808", "\"1\""] {
        assert!(serde_json::from_str::<Revision>(text).is_err());
    }
}

#[test]
fn frozen_unicode_fixture_preserves_original_spelling() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/domain/names-v1.json")).unwrap();
    assert_eq!(fixture["normalization_version"], NORMALIZATION_VERSION);
    assert_eq!(NORMALIZATION_UNICODE_VERSION, (17, 0, 0));
    assert_eq!(LOWERCASE_UNICODE_VERSION, char::UNICODE_VERSION);
    assert_eq!(
        NORMALIZATION_UNICODE_VERSION,
        unicode_normalization::UNICODE_VERSION
    );
    for case in fixture["cases"].as_array().unwrap() {
        let text = case["input"].as_str().unwrap();
        let name = LogicalName::new(text).unwrap();
        assert_eq!(name.as_str(), text);
        assert_eq!(name.key().as_str(), case["key"].as_str().unwrap());
        let encoded = serde_json::to_string(&name).unwrap();
        assert_eq!(serde_json::from_str::<LogicalName>(&encoded).unwrap(), name);
    }
    assert_ne!(
        LogicalName::new("Straße").unwrap().key(),
        LogicalName::new("STRASSE").unwrap().key()
    );
    assert_ne!(
        LogicalName::new("σ").unwrap().key(),
        LogicalName::new("ς").unwrap().key()
    );
}

#[test]
fn logical_names_use_original_utf8_byte_limits_not_character_count() {
    for text in [
        "", ".", "..", "a/b", "a\\b", "a\0b", "a\nb", "\u{7f}", "\u{85}",
    ] {
        assert!(LogicalName::new(text).is_err());
    }
    assert!(LogicalName::new("a".repeat(255)).is_ok());
    assert!(matches!(
        LogicalName::new("é".repeat(128)),
        Err(DomainError::InvalidName {
            reason: NameReason::TooLong,
            ..
        })
    ));
    assert!(LogicalName::new("é".repeat(127) + "x").is_ok());
    assert!(LogicalName::with_limit("abc", 2).is_err());
    assert!(LogicalName::with_limit("abc", 0).is_err());
    assert!(LogicalName::with_limit("abc", 256).is_err());
    assert!(serde_json::from_str::<LogicalName>("\"../escape\"").is_err());
}

#[test]
fn export_validation_is_separate_and_never_sanitizes_or_resolves_a_host_path() {
    for text in [
        "CON",
        "con.txt",
        "PRN.pdf",
        "AUX",
        "NUL.bin",
        "COM1",
        "LPT9.log",
        "COM¹.txt",
        "LPT²",
        "CONIN$",
        "CONOUT$",
        "con .txt",
    ] {
        let logical = LogicalName::new(text).unwrap();
        assert!(
            matches!(
                ExportPath::new(vec![logical]),
                Err(DomainError::InvalidExportPath {
                    reason: ExportReason::ReservedDevice,
                    ..
                })
            ),
            "{text}"
        );
    }
    for text in [
        "C:",
        "report?.txt",
        "a*b",
        "a|b",
        "a<b",
        "a>b",
        "a\"b",
        "trailing.",
        "trailing ",
    ] {
        assert!(ExportPath::new(vec![LogicalName::new(text).unwrap()]).is_err());
    }
    let components = vec![
        LogicalName::new("cartella").unwrap(),
        LogicalName::new("COM10.txt").unwrap(),
    ];
    assert_eq!(
        ExportPath::new(components.clone()).unwrap().components(),
        components
    );
    assert!(ExportPath::new(vec![]).is_err());
    assert!(ExportPath::new(vec![LogicalName::new("x").unwrap(); 257]).is_err());
}

#[test]
fn error_display_is_a_stable_code_without_untrusted_text() {
    let err = LogicalName::new("private\nname").unwrap_err();
    assert_eq!(err.to_string(), "invalid_name");
    assert!(!format!("{err:?}").contains("private"));
    assert_eq!(
        DomainError::DiskBudgetExceeded {
            requested: 5,
            available: 2
        }
        .code(),
        "disk_budget_exceeded"
    );
}
