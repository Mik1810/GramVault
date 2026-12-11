//! Search-only keys. The catalog index must use the same Unicode version
//! until a migration rebuilds it with new tables.
use unicode_normalization::UnicodeNormalization;

mod case_folding;

const _: () = {
    let version = unicode_normalization::UNICODE_VERSION;
    assert!(version.0 == 17 && version.1 == 0 && version.2 == 0);
};

pub fn fold(text: &str) -> String {
    // ASCII is common in names and already normalized.
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }

    let mut folded = String::with_capacity(text.len());
    for scalar in text.nfd() {
        match case_folding::MAPPINGS.binary_search_by_key(&scalar, |&(source, _)| source) {
            Ok(index) => folded.push_str(case_folding::MAPPINGS[index].1),
            Err(_) => folded.push(scalar),
        }
    }
    folded.nfc().collect()
}
