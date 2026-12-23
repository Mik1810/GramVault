//! What the user leaves out of one synced folder (#96): subfolders of it and
//! file extensions. Leaving something out never removes it from the archive.
use gramvault_domain::{LogicalName, NameKey};
use serde::{Deserialize, Serialize};

/// The most entries of each kind.
pub const MAX_EXCLUSIONS: usize = 100;
/// The longest extension, in characters.
const MAX_EXTENSION: usize = 32;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exclusions {
    /// Below the synced folder, with `/`.
    #[serde(default)]
    pub folders: Vec<String>,
    /// Lower case, without the dot.
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("this exclusion cannot be used")]
pub struct InvalidExclusion;

/// A name as extensions are compared. Lower case depends on what is around a
/// Greek sigma, which the two sides of a suffix do not share.
fn fold(text: &str) -> String {
    NameKey::for_prefix(text)
        .as_str()
        .replace('\u{3c2}', "\u{3c3}")
}

/// The names of a path as the archive compares them; None when one of them
/// could not be in the archive at all.
fn keys(relative: &str) -> Option<Vec<NameKey>> {
    relative
        .split('/')
        .map(|name| LogicalName::new(name).ok().map(|name| name.key().clone()))
        .collect()
}

/// `iso`, `.iso` and `*.ISO` are one extension.
fn extension(text: &str) -> Result<String, InvalidExclusion> {
    let text = text.trim();
    let text = text.strip_prefix('*').unwrap_or(text);
    // As the archive compares names, so that any spelling of one matches.
    let text = fold(text.strip_prefix('.').unwrap_or(text));
    let valid = !text.is_empty()
        && !text.starts_with('.')
        && !text.ends_with('.')
        && text.chars().count() <= MAX_EXTENSION
        && !text
            .chars()
            .any(|c| c.is_control() || r#"/\*?:"<>|"#.contains(c));
    valid.then_some(text).ok_or(InvalidExclusion)
}

impl Exclusions {
    /// As stored: valid, in order, each entry once.
    pub fn new(folders: &[String], extensions: &[String]) -> Result<Self, InvalidExclusion> {
        let mut kept: Vec<(Vec<NameKey>, &String)> = Vec::new();
        for folder in folders {
            let keys = keys(folder).ok_or(InvalidExclusion)?;
            if !kept.iter().any(|(other, _)| *other == keys) {
                kept.push((keys, folder));
            }
        }
        kept.sort_by(|a, b| a.1.cmp(b.1));
        let mut extensions = extensions
            .iter()
            .map(|text| extension(text))
            .collect::<Result<Vec<_>, _>>()?;
        extensions.sort();
        extensions.dedup();
        if kept.len() > MAX_EXCLUSIONS || extensions.len() > MAX_EXCLUSIONS {
            return Err(InvalidExclusion);
        }
        Ok(Self {
            folders: kept.into_iter().map(|(_, folder)| folder.clone()).collect(),
            extensions,
        })
    }

    /// Whether the file at `relative`, below the synced folder, is left out.
    pub fn covers(&self, relative: &str) -> bool {
        self.matcher().excludes(relative, false)
    }

    pub(super) fn matcher(&self) -> Matcher {
        Matcher {
            folders: self.folders.iter().filter_map(|path| keys(path)).collect(),
            suffixes: self
                .extensions
                .iter()
                .map(|extension| format!(".{extension}"))
                .collect(),
        }
    }
}

/// Exclusions ready to be asked about many paths.
pub(super) struct Matcher {
    folders: Vec<Vec<NameKey>>,
    suffixes: Vec<String>,
}

impl Matcher {
    /// Whether the file or folder at `relative`, below the synced folder, is
    /// left out: an excluded folder or anything in it, or a file with an
    /// excluded extension.
    pub(super) fn excludes(&self, relative: &str, folder: bool) -> bool {
        let inside = !self.folders.is_empty()
            && keys(relative)
                .is_some_and(|path| self.folders.iter().any(|out| path.starts_with(out)));
        if inside {
            return true;
        }
        if folder || self.suffixes.is_empty() {
            return false;
        }
        let name = fold(relative.rsplit('/').next().unwrap_or(relative));
        self.suffixes
            .iter()
            .any(|suffix| name.ends_with(suffix.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn exclusions_are_stored_once_and_in_order() {
        let stored = Exclusions::new(
            &texts(&["b/raw", "A", "a"]),
            &texts(&[" .ISO ", "*.tar.gz", "iso"]),
        )
        .unwrap();
        assert_eq!(stored.folders, texts(&["A", "b/raw"]));
        assert_eq!(stored.extensions, texts(&["iso", "tar.gz"]));
    }

    #[test]
    fn what_cannot_be_a_folder_or_an_extension_is_refused() {
        for folder in ["", "a//b", "..", "a/.."] {
            assert!(Exclusions::new(&texts(&[folder]), &[]).is_err(), "{folder}");
        }
        let long = "x".repeat(MAX_EXTENSION + 1);
        for text in ["", ".", "*", "*.", "a/b", "a*", "iso.", "..iso", &long] {
            assert!(Exclusions::new(&[], &texts(&[text])).is_err(), "{text}");
        }
    }

    #[test]
    fn a_folder_covers_what_is_in_it_and_an_extension_only_files() {
        let out = Exclusions::new(&texts(&["Photos/Raw"]), &texts(&["iso"]))
            .unwrap()
            .matcher();
        assert!(out.excludes("photos/raw", true));
        assert!(out.excludes("Photos/RAW/2026/a.jpg", false));
        assert!(!out.excludes("Photos/Raw2/a.jpg", false));
        assert!(!out.excludes("Raw/a.jpg", false));
        assert!(out.excludes("disks/Old.ISO", false));
        assert!(!out.excludes("disks.iso", true));
        assert!(!out.excludes("iso", false));
    }

    #[test]
    fn an_extension_matches_however_its_letters_are_composed() {
        let out = Exclusions::new(&[], &texts(&["\u{c9}"])).unwrap();
        assert!(out.covers("report.e\u{301}"));
        assert!(out.covers("report.\u{e9}"));
        // A capital sigma at the end of a name is written as a final one.
        let sigma = Exclusions::new(&[], &texts(&["\u{3a3}"])).unwrap();
        assert!(sigma.covers("report.\u{3a3}"));
    }
}
