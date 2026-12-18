//! Where a file sits in a folder listing, computed outside SQLite: the
//! window places a file still uploading where the confirmed row will be,
//! so it never moves once Telegram confirms it. The order is the one of
//! `finish_ordered` in navigation: the sort column, then the name key
//! (binary), then the node id (binary); SQLite puts NULL first.
use super::navigation::{NodeEntry, SortKey};
use gramvault_domain::{LogicalName, NodeId};
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Lead {
    None,
    Text(String),
    Size(Option<u64>),
    Uploaded(Option<String>),
}

/// A file's place in an ascending listing; compare two with `comes_after`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileOrder {
    lead: Lead,
    key: String,
    id: [u8; 16],
}

impl FileOrder {
    fn new(
        sort: SortKey,
        name: &LogicalName,
        size: Option<u64>,
        uploaded: Option<String>,
        id: NodeId,
    ) -> Self {
        let key = name.key().as_str().to_owned();
        let lead = match sort {
            SortKey::Name => Lead::None,
            SortKey::Type => Lead::Text(crate::connection::extension(&key).to_owned()),
            SortKey::Size => Lead::Size(size),
            SortKey::Uploaded => Lead::Uploaded(uploaded),
        };
        Self {
            lead,
            key,
            id: *id.as_bytes(),
        }
    }

    /// A file of a listing; None for a folder or a row without a name.
    pub fn of_entry(sort: SortKey, entry: &NodeEntry) -> Option<Self> {
        if entry.node.kind != gramvault_domain::NodeKind::File {
            return None;
        }
        let name = entry.node.name.as_ref()?;
        Some(Self::new(
            sort,
            name,
            entry.size,
            entry.uploaded_at.clone(),
            entry.node.id,
        ))
    }

    /// A new file still uploading: its upload time is now, later than every
    /// file already confirmed.
    pub fn of_upload(sort: SortKey, name: &LogicalName, size: Option<u64>, id: NodeId) -> Self {
        Self::new(sort, name, size, Some("\u{10FFFF}".to_owned()), id)
    }

    /// True when `self` is listed after `other` (the listing reversed when
    /// `descending`).
    pub fn comes_after(&self, other: &Self, descending: bool) -> bool {
        let order = self.cmp(other);
        if descending {
            order == Ordering::Less
        } else {
            order == Ordering::Greater
        }
    }
}
