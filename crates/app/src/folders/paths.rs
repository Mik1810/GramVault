//! Deterministic mapping from logical names to Windows-safe path components
//! (#19). Local components are shortened only when their full spelling
//! would exceed the portable name limit.
use gramvault_domain::names::MAX_NAME_UTF8_BYTES;
use std::collections::{HashMap, HashSet};

const FORBIDDEN: [char; 7] = ['<', '>', ':', '"', '|', '?', '*'];

fn device(stem: &str) -> bool {
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Replaces forbidden characters and trailing dots/spaces with `_` and
/// prefixes reserved device names. A valid name is returned unchanged.
pub fn windows_safe(name: &str) -> String {
    let mut safe: String = name
        .chars()
        .map(|c| {
            if FORBIDDEN.contains(&c) || c.is_control() || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = safe.trim_end_matches(['.', ' ']).len();
    if trimmed < safe.len() {
        let tail = safe.len() - trimmed;
        safe.truncate(trimmed);
        safe.push_str(&"_".repeat(tail));
    }
    if safe.is_empty() || safe == "." || safe == ".." {
        safe = "_".into();
    }
    let stem = safe.split('.').next().unwrap_or("");
    if device(stem) {
        safe.insert(0, '_');
    }
    safe
}

fn split_extension(name: &str) -> (&str, &str) {
    name.rfind('.')
        .filter(|&index| index > 0)
        .map_or((name, ""), |index| name.split_at(index))
}

fn fit_component(stem: &str, suffix: &str, extension: &str) -> String {
    let remaining = MAX_NAME_UTF8_BYTES - suffix.len();
    if stem.len() + extension.len() <= remaining {
        return format!("{stem}{suffix}{extension}");
    }

    // Keep at least the first scalar of the stem. An extension that takes
    // nearly the whole component may then need shortening as well.
    let minimum_stem = stem.chars().next().map_or(0, char::len_utf8);
    let extension = extension[..extension.floor_char_boundary(remaining - minimum_stem)]
        .trim_end_matches(['.', ' ']);
    let stem = &stem[..stem.floor_char_boundary(remaining - extension.len())];
    let stem = if suffix.is_empty() && extension.is_empty() {
        stem.trim_end_matches(['.', ' '])
    } else {
        stem
    };
    format!("{stem}{suffix}{extension}")
}

pub(crate) fn numbered(name: &str, n: u32) -> String {
    let (stem, extension) = split_extension(name);
    fit_component(stem, &format!(" ({n})"), extension)
}

/// The name an earlier version of a file is saved under (#115): `label`, in
/// the user's language, goes before the extension. What a file name cannot
/// have in it, as the colon of a time, is replaced.
pub(crate) fn labelled(name: &str, label: &str) -> String {
    let (stem, extension) = split_extension(name);
    fit_component(stem, &format!(" ({})", windows_safe(label)), extension)
}

pub(crate) fn numbered_folder(name: &str, n: u32) -> String {
    fit_component(name, &format!(" ({n})"), "")
}

/// Windows compares names case-insensitively. Unicode lowercase is used as
/// the collision key; the first spelling in snapshot order keeps its name.
fn key(name: &str) -> String {
    name.to_lowercase()
}

/// Assigns names per destination directory in snapshot order, so the same
/// snapshot always yields the same paths.
#[derive(Default)]
pub struct NameMapper<P> {
    taken: HashMap<P, HashSet<String>>,
    next_suffix: HashMap<P, HashMap<String, u32>>,
}

impl<P: std::hash::Hash + Eq + Clone> NameMapper<P> {
    pub fn new() -> Self {
        Self {
            taken: HashMap::new(),
            next_suffix: HashMap::new(),
        }
    }

    /// Reserves a name (e.g. the manifest) so no entry can take it.
    pub fn reserve(&mut self, parent: &P, name: &str) {
        self.taken
            .entry(parent.clone())
            .or_default()
            .insert(key(name));
    }

    /// Returns the effective component for `original` in `parent`.
    pub fn assign(&mut self, parent: &P, original: &str) -> String {
        let safe = windows_safe(original);
        let (stem, extension) = split_extension(&safe);
        self.assign_parts(parent, stem, "", extension)
    }

    /// Marks a historical version and reports any additional path mapping.
    pub(crate) fn assign_version(
        &mut self,
        parent: &P,
        original: &str,
        version: usize,
    ) -> (String, bool) {
        let suffix = format!(" (versione {version})");
        let (stem, extension) = split_extension(original);
        let preferred = format!("{stem}{suffix}{extension}");
        // Sanitize the version's full name, as before. In particular,
        // CON (versione 1).txt does not need the device-name prefix.
        let safe = windows_safe(&preferred);
        let extension_len = if extension.is_empty() {
            0
        } else {
            windows_safe(extension).len()
        };
        let extension_start = safe.len() - extension_len;
        let stem = &safe[..extension_start - suffix.len()];
        let mapped = self.assign_parts(parent, stem, &suffix, &safe[extension_start..]);
        let changed = mapped != preferred;
        (mapped, changed)
    }

    fn assign_parts(&mut self, parent: &P, stem: &str, suffix: &str, extension: &str) -> String {
        let taken = self.taken.entry(parent.clone()).or_default();
        let mut candidate = fit_component(stem, suffix, extension);
        if !taken.contains(&key(&candidate)) {
            taken.insert(key(&candidate));
            return candidate;
        }

        // Different unshortened components can produce the same initial name
        // but different numbered names. NUL separates the sanitized components.
        let mut sequence = String::with_capacity(stem.len() + suffix.len() + extension.len() + 2);
        sequence.push_str(stem);
        sequence.push('\0');
        sequence.push_str(suffix);
        sequence.push('\0');
        sequence.push_str(extension);
        let next = self
            .next_suffix
            .entry(parent.clone())
            .or_default()
            .entry(sequence)
            .or_insert(1);
        loop {
            candidate = fit_component(stem, &format!("{suffix} ({next})"), extension);
            *next += 1;
            if !taken.contains(&key(&candidate)) {
                taken.insert(key(&candidate));
                return candidate;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbering_remembers_the_next_suffix_in_each_directory() {
        let mut mapper = NameMapper::new();
        assert_eq!(mapper.assign(&0, "foto.jpg"), "foto.jpg");
        assert_eq!(mapper.assign(&1, "foto.jpg"), "foto.jpg");
        assert!(mapper.next_suffix.is_empty());

        mapper.reserve(&0, "FOTO (2).JPG");
        assert_eq!(mapper.assign(&0, "foto.jpg"), "foto (1).jpg");
        for n in 3..=1_000 {
            assert_eq!(mapper.assign(&0, "foto.jpg"), format!("foto ({n}).jpg"));
        }
        assert_eq!(mapper.next_suffix[&0].len(), 1);
        assert_eq!(mapper.next_suffix[&0]["foto\0\0.jpg"], 1_001);
        assert_eq!(mapper.assign(&1, "foto.jpg"), "foto (1).jpg");
        assert_eq!(mapper.next_suffix[&1]["foto\0\0.jpg"], 2);
    }

    #[test]
    fn shortened_names_with_different_numbered_forms_use_separate_sequences() {
        let mut mapper = NameMapper::new();
        let common_stem = "x".repeat(251);
        let with_extension = format!("{common_stem}.txt");
        let without_extension = format!("{with_extension} additional text");

        mapper.reserve(&0, &with_extension);
        assert_eq!(
            mapper.assign(&0, &with_extension),
            format!("{} (1).txt", "x".repeat(247))
        );
        assert_eq!(
            mapper.assign_parts(&0, &without_extension, "", ""),
            format!("{common_stem} (1)")
        );
    }

    #[test]
    fn windows_sanitization_keeps_names_that_already_fit() {
        assert_eq!(windows_safe("report.pdf"), "report.pdf");
        assert_eq!(windows_safe("a:b?c"), "a_b_c");
        assert_eq!(windows_safe("notes. "), "notes__");
        assert_eq!(windows_safe("CON.txt"), "_CON.txt");
        assert_eq!(windows_safe("lpt1"), "_lpt1");
        assert_eq!(windows_safe("COM10"), "COM10");
        assert_eq!(windows_safe("..."), "___");
        let long = "x".repeat(255);
        assert_eq!(windows_safe(&long), long);
    }

    #[test]
    fn numbered_names_fit_without_splitting_unicode_or_losing_the_suffix() {
        let original = format!("{}xyz.pdf", "é".repeat(124));
        assert_eq!(original.len(), 255);
        let candidate = numbered(&original, 1);
        assert_eq!(candidate, format!("{} (1).pdf", "é".repeat(123)));
        assert!(candidate.len() <= 255);
        let long_extension = format!("x.{}", "é".repeat(126));
        let candidate = numbered(&long_extension, 1);
        assert!(candidate.starts_with("x (1)."));
        assert!(candidate.len() <= 255);
    }

    #[test]
    fn an_earlier_version_is_named_after_its_file_and_label() {
        let label = "versione 2026-12-24 18.30";
        assert_eq!(
            labelled("notes.tar.gz", label),
            "notes.tar (versione 2026-12-24 18.30).gz"
        );
        assert_eq!(
            labelled("README", label),
            "README (versione 2026-12-24 18.30)"
        );
        assert_eq!(
            labelled("a.txt", "24/12/2026 18:30"),
            "a (24_12_2026 18_30).txt"
        );
        let long = labelled(&format!("{}.pdf", "é".repeat(125)), label);
        assert!(long.len() <= 255 && long.ends_with("é (versione 2026-12-24 18.30).pdf"));
    }

    #[test]
    fn versions_keep_both_suffixes_when_the_mapped_name_collides() {
        let mut mapper = NameMapper::new();
        let name = format!("{}.txt", "x".repeat(251));
        let preferred = format!("{} (versione 1).txt", "x".repeat(238));
        mapper.reserve(&0, &preferred);
        let (mapped, changed) = mapper.assign_version(&0, &name, 1);
        assert!(changed);
        assert_eq!(mapped.len(), 255);
        assert!(mapped.ends_with(" (versione 1) (1).txt"));
        assert_eq!(
            mapper.assign_version(&0, "CON.txt", 1),
            ("CON (versione 1).txt".into(), false)
        );
    }

    #[test]
    fn case_insensitive_collisions_get_stable_numbered_names() {
        let mut mapper = NameMapper::new();
        mapper.reserve(&0, "gramvault-export.json");
        assert_eq!(mapper.assign(&0, "Photo.JPG"), "Photo.JPG");
        assert_eq!(mapper.assign(&0, "photo.jpg"), "photo (1).jpg");
        assert_eq!(mapper.assign(&0, "PHOTO.jpg"), "PHOTO (2).jpg");
        assert_eq!(mapper.assign(&0, "a:b"), "a_b");
        assert_eq!(mapper.assign(&0, "a_b"), "a_b (1)");
        assert_eq!(
            mapper.assign(&0, "GramVault-Export.json"),
            "GramVault-Export (1).json"
        );
        assert_eq!(mapper.assign(&1, "photo.jpg"), "photo.jpg", "per directory");
    }
}
