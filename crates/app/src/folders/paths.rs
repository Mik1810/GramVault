//! Deterministic mapping from logical names to Windows-safe path components
//! (#19). Names are never truncated; every changed name is reported.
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

fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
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
}

impl<P: std::hash::Hash + Eq + Clone> NameMapper<P> {
    pub fn new() -> Self {
        Self {
            taken: HashMap::new(),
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
        let base = windows_safe(original);
        let taken = self.taken.entry(parent.clone()).or_default();
        let mut candidate = base.clone();
        let mut n = 1;
        while taken.contains(&key(&candidate)) {
            candidate = numbered(&base, n);
            n += 1;
        }
        taken.insert(key(&candidate));
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_names_are_mapped_deterministically_without_truncation() {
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
