//! Search-only keys. The catalog index must use the same Unicode version
//! until a migration rebuilds it with new tables.
use std::ops::Range;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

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

/// Where the [fold]ed text `folded` first occurs in the folding of `name`,
/// as a byte range of `name`, for highlighting a search result. The range
/// covers whole characters with their combining marks: a text that ends
/// inside the folding of one, such as `s` inside `ß`, covers it. `None`
/// when the text does not occur, or when the name does not fold one
/// character at a time and a range could be wrong.
pub fn find(name: &str, folded: &str) -> Option<Range<usize>> {
    if folded.is_empty() {
        return None;
    }
    if name.is_ascii() {
        let start = name.to_ascii_lowercase().find(folded)?;
        return Some(start..start + folded.len());
    }
    // Each character with the combining marks after it, folded on its own:
    // where its folding ends, and where it is in the name.
    let mut pieces = String::with_capacity(name.len());
    let mut bounds = Vec::new();
    let mut chars = name.char_indices().peekable();
    while let Some((start, first)) = chars.next() {
        let mut end = start + first.len_utf8();
        while let Some(&(at, mark)) = chars.peek() {
            if canonical_combining_class(mark) == 0 {
                break;
            }
            end = at + mark.len_utf8();
            chars.next();
        }
        pieces.push_str(&fold(&name[start..end]));
        bounds.push((pieces.len(), start..end));
    }
    if pieces != fold(name) {
        return None;
    }
    let at = pieces.find(folded)?;
    let last = at + folded.len();
    let (_, first) = bounds.iter().find(|(piece_end, _)| *piece_end > at)?;
    let (_, final_char) = bounds.iter().find(|(piece_end, _)| *piece_end >= last)?;
    Some(first.start..final_char.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked<'a>(name: &'a str, text: &str) -> Option<&'a str> {
        find(name, &fold(text)).map(|range| &name[range])
    }

    #[test]
    fn the_found_text_maps_back_to_whole_characters_of_the_name() {
        assert_eq!(marked("Bonifico marzo.pdf", "FI"), Some("fi"));
        assert_eq!(marked("File di prova", "fi"), Some("Fi"));
        assert_eq!(marked("100%_fi", "%_F"), Some("%_f"));
        assert_eq!(marked("Große Straße", "strasse"), Some("Straße"));
        assert_eq!(marked("Große Straße", "s"), Some("ß"));
        assert_eq!(marked("Ελλάδα 2024", "ΕΛΛΆΔΑ"), Some("Ελλάδα"));
        assert_eq!(marked("Cafe\u{301} crème", "CAFÉ"), Some("Cafe\u{301}"));
        assert_eq!(marked("写真 日本語.png", "本"), Some("本"));
        assert_eq!(marked("Altro", "zz"), None);
        assert_eq!(marked("Altro", ""), None);
    }
}
