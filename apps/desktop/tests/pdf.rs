//! The first page of a PDF, drawn by the real program in a process of its own
//! (#121).
#![cfg(all(any(windows, target_os = "linux"), feature = "desktop-ui"))]

#[path = "../src/pdf.rs"]
#[allow(dead_code)]
mod pdf;

use pdf::Page;
use std::path::Path;
use std::time::{Duration, Instant};

const TEXT: &str = "1 0 0 rg 0 421 595 421 re f";

/// A PDF of these objects, numbered from 1; the first is its catalog.
fn file(objects: &[String]) -> Vec<u8> {
    let mut pdf = String::from("%PDF-1.7\n");
    let mut table = String::from("0000000000 65535 f \n");
    for (at, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", pdf.len());
        pdf += &format!("{} 0 obj\n{object}\nendobj\n", at + 1);
    }
    let size = objects.len() + 1;
    let start = pdf.len();
    pdf += &format!(
        "xref\n0 {size}\n{table}trailer<</Size {size}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF"
    );
    pdf.into_bytes()
}

fn stream(entries: &str, body: &str) -> String {
    let length = body.len();
    format!("<<{entries}/Length {length}>>\nstream\n{body}\nendstream")
}

/// One page of this size, with what draws it and what that uses.
fn page(size: &str, body: &str, uses: &str, more: &[String]) -> Vec<u8> {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 {size}]/Contents 4 0 R/Resources<<{uses}>>>>"
        ),
        stream("", body),
    ];
    objects.extend_from_slice(more);
    file(&objects)
}

fn drawn(bytes: &[u8]) -> Option<Page> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prova.pdf");
    std::fs::write(&path, bytes).unwrap();
    let page = pdf::drawn_by(Path::new(env!("CARGO_BIN_EXE_gramvault-desktop")), &path);
    // Whatever happened, nothing holds the file any more.
    std::fs::remove_file(&path).unwrap();
    page
}

#[test]
fn the_first_page_is_drawn_whole() {
    let page = drawn(&page("595 842", TEXT, "", &[])).unwrap();
    assert_eq!((page.width, page.height), (226, 320));
    assert_eq!(page.rgb[..3], [255, 0, 0], "red above");
    assert_eq!(page.rgb[page.rgb.len() - 3..], [255; 3], "white below");
}

#[test]
fn what_cannot_be_drawn_has_no_picture() {
    let whole = page("595 842", TEXT, "", &[]);
    for bytes in [
        &b""[..],
        b"not a PDF",
        &whole[..60],
        &page("100000 1", TEXT, "", &[]),
        &file(&[
            "<</Type/Catalog/Pages 2 0 R>>".into(),
            "<</Type/Pages/Kids[2 0 R 2 0 R]/Count 2>>".into(),
        ]),
    ] {
        let size = drawn(bytes).map(|page| (page.width, page.height));
        assert_eq!(size, None, "{}", String::from_utf8_lossy(bytes));
    }
}

/// Each form draws the next one twice: a billion squares in a few KB.
#[test]
fn one_that_never_ends_is_stopped() {
    let forms: Vec<_> = (0..30)
        .map(|at| {
            let entries = format!(
                "/Type/XObject/Subtype/Form/BBox[0 0 600 900]/Resources<</XObject<</X {} 0 R>>>>",
                at + 6
            );
            let body = if at < 29 {
                "/X Do /X Do"
            } else {
                "10 10 9 9 re f"
            };
            stream(&entries, body)
        })
        .collect();
    let start = Instant::now();
    assert_eq!(
        drawn(&page("595 842", "/X Do", "/XObject<</X 5 0 R>>", &forms)),
        None
    );
    assert!(start.elapsed() < Duration::from_secs(10));
}

/// Two million lines, more than the memory it may take.
#[test]
fn one_that_takes_too_much_memory_is_stopped() {
    let lines = "0 0 m 595 842 l 1 w S 595 0 m 0 842 l S\n".repeat(1_000_000);
    assert_eq!(drawn(&page("595 842", &lines, "", &[])), None);
}
