//! Byte progress of the files TDLib is uploading or downloading, taken from
//! `updateFile` (#16, #25). It is observed in the ordered update consumer,
//! so it keeps moving while a long command holds the driver; a hook hands
//! every change to the frontend without waiting for that command.
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Upload,
    Download,
}

/// Sum over the files currently moving in one direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TransferProgress {
    pub direction: Direction,
    pub done: u64,
    pub total: u64,
    pub files: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileState {
    direction: Direction,
    done: u64,
    total: u64,
    /// The file itself, when TDLib names it. After a send TDLib can know one
    /// file under several ids and reports each of them.
    same_as: Option<String>,
}

/// The remote id of the file, or its local path before it has one.
fn identity(file: &Value) -> Option<String> {
    [&file["remote"]["unique_id"], &file["local"]["path"]]
        .into_iter()
        .find_map(|value| value.as_str().filter(|text| !text.is_empty()))
        .map(str::to_owned)
}

pub type ProgressHook = Box<dyn FnMut(Option<TransferProgress>) + Send>;

/// A file in parts being downloaded (#87): TDLib counts one part at a time,
/// so a download of `part` bytes is shown as `before` bytes of the file
/// already rebuilt plus its own, out of the `whole` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub before: u64,
    pub part: u64,
    pub stored_part: Option<u64>,
    pub whole: u64,
}

/// Control documents (events, bootstrap, checkpoint roots) are a few KiB;
/// below this size a file is not shown, so the bar follows the user's files.
pub const MIN_SHOWN: u64 = 64 * 1024;

#[derive(Default)]
pub struct Transfers {
    files: BTreeMap<i64, FileState>,
    last: Option<TransferProgress>,
    hook: Option<ProgressHook>,
    frame: Option<Frame>,
}

impl Transfers {
    pub fn set_hook(&mut self, hook: Option<ProgressHook>) {
        self.hook = hook;
    }

    /// Sets or clears the frame of a file in parts being downloaded.
    pub fn set_frame(&mut self, frame: Option<Frame>) {
        self.frame = frame;
        self.publish();
    }

    pub fn current(&self) -> Option<TransferProgress> {
        self.last
    }

    /// Reads one TDLib update; anything but `updateFile` is ignored.
    pub fn observe(&mut self, update: &Value) {
        if update["@type"] != "updateFile" {
            return;
        }
        let file = &update["file"];
        let Some(id) = file["id"].as_i64() else {
            return;
        };
        let total = file["size"]
            .as_u64()
            .filter(|size| *size > 0)
            .or_else(|| file["expected_size"].as_u64())
            .unwrap_or(0);
        let state = if file["remote"]["is_uploading_active"] == true {
            Some(FileState {
                direction: Direction::Upload,
                done: file["remote"]["uploaded_size"].as_u64().unwrap_or(0),
                total,
                same_as: identity(file),
            })
        } else if file["local"]["is_downloading_active"] == true {
            Some(FileState {
                direction: Direction::Download,
                done: file["local"]["downloaded_size"].as_u64().unwrap_or(0),
                total,
                same_as: identity(file),
            })
        } else {
            None
        };
        match state {
            Some(state) => {
                self.files.insert(id, state);
            }
            None => {
                self.files.remove(&id);
            }
        }
        self.publish();
    }

    /// Hands a changed summary to the hook.
    fn publish(&mut self) {
        let next = self.summary();
        if next != self.last {
            self.last = next;
            if let Some(hook) = self.hook.as_mut() {
                hook(next);
            }
        }
    }

    /// Uploads win over downloads: the verification read after an upload is
    /// part of the same operation and should not replace its bar.
    fn summary(&self) -> Option<TransferProgress> {
        let shown = || self.files.values().filter(|file| file.total >= MIN_SHOWN);
        let direction = if shown().any(|file| file.direction == Direction::Upload) {
            Direction::Upload
        } else if shown().next().is_none() {
            return None;
        } else {
            Direction::Download
        };
        let mut progress = TransferProgress {
            direction,
            done: 0,
            total: 0,
            files: 0,
        };
        let mut counted = BTreeSet::new();
        for file in self
            .files
            .values()
            .filter(|file| file.direction == direction && file.total >= MIN_SHOWN)
        {
            if file
                .same_as
                .as_ref()
                .is_some_and(|same| !counted.insert(same))
            {
                continue;
            }
            let (mut done, mut total) = (
                file.done.min(file.total.max(file.done)),
                file.total.max(file.done),
            );
            // A part of the file in parts being rebuilt counts as the file.
            if let Some(frame) = self.frame.filter(|frame| {
                direction == Direction::Download
                    && file.total == frame.stored_part.unwrap_or(frame.part)
            }) {
                done = (frame.before + done.min(frame.part)).min(frame.whole);
                total = frame.whole;
            }
            progress.done += done;
            progress.total += total;
            progress.files += 1;
        }
        Some(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn upload(id: i64, done: u64, size: u64, active: bool) -> Value {
        json!({"@type":"updateFile","file":{"id":id,"size":size,"expected_size":size,
            "local":{"is_downloading_active":false,"downloaded_size":size},
            "remote":{"is_uploading_active":active,"uploaded_size":done}}})
    }

    #[test]
    fn uploads_add_up_and_finished_files_leave_the_bar() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut transfers = Transfers::default();
        let sink = seen.clone();
        transfers.set_hook(Some(Box::new(move |progress| {
            sink.lock().unwrap().push(progress)
        })));
        transfers.observe(&json!({"@type":"updateNewMessage"}));
        transfers.observe(&upload(1, 100_000, 1_000_000, true));
        transfers.observe(&upload(2, 0, 3_000_000, true));
        transfers.observe(&upload(2, 0, 3_000_000, true));
        assert_eq!(
            transfers.current(),
            Some(TransferProgress {
                direction: Direction::Upload,
                done: 100_000,
                total: 4_000_000,
                files: 2
            })
        );
        transfers.observe(&upload(1, 1_000_000, 1_000_000, false));
        transfers.observe(&upload(2, 3_000_000, 3_000_000, false));
        assert_eq!(transfers.current(), None);
        // The repeated update did not notify twice; the end is reported.
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(seen.lock().unwrap().last(), Some(&None));
    }

    #[test]
    fn control_documents_never_reach_the_bar() {
        let mut transfers = Transfers::default();
        transfers.observe(&upload(5, 100, 1_800, true));
        assert_eq!(transfers.current(), None);
        transfers.observe(&upload(6, 1_000, 2_000_000, true));
        assert_eq!(
            transfers.current().map(|p| (p.total, p.files)),
            Some((2_000_000, 1))
        );
    }

    #[test]
    fn downloads_show_only_when_nothing_is_uploading() {
        let mut transfers = Transfers::default();
        let download = json!({"@type":"updateFile","file":{"id":9,"size":0,"expected_size":500_000,
            "local":{"is_downloading_active":true,"downloaded_size":200_000},
            "remote":{"is_uploading_active":false,"uploaded_size":0}}});
        transfers.observe(&download);
        assert_eq!(
            transfers.current(),
            Some(TransferProgress {
                direction: Direction::Download,
                done: 200_000,
                total: 500_000,
                files: 1
            })
        );
        transfers.observe(&upload(1, 10_000, 100_000, true));
        assert_eq!(
            transfers.current().map(|p| p.direction),
            Some(Direction::Upload)
        );
    }

    fn download(id: i64, done: u64, size: u64) -> Value {
        json!({"@type":"updateFile","file":{"id":id,"size":size,"expected_size":size,
            "local":{"is_downloading_active":true,"downloaded_size":done},
            "remote":{"is_uploading_active":false,"uploaded_size":0}}})
    }

    /// After a send in the same session TDLib reports one file under several
    /// ids: it counted three times, 6.6 GB for a file of 2.2 GB.
    #[test]
    fn one_file_under_several_ids_counts_once() {
        let mut transfers = Transfers::default();
        let part = |id: i64| {
            let mut update = download(id, 100_000, 400_000);
            update["file"]["remote"]["unique_id"] = json!("same");
            update
        };
        for id in [3, 4, 5] {
            transfers.observe(&part(id));
        }
        transfers.set_frame(Some(Frame {
            before: 800_000,
            part: 400_000,
            stored_part: None,
            whole: 1_500_000,
        }));
        assert_eq!(
            transfers.current().map(|p| (p.done, p.total, p.files)),
            Some((900_000, 1_500_000, 1))
        );
        // The other ids still stand for the file when one stops.
        let mut stopped = part(3);
        stopped["file"]["local"]["is_downloading_active"] = json!(false);
        transfers.observe(&stopped);
        assert_eq!(transfers.current().map(|p| p.files), Some(1));
    }

    /// A file in parts (#87): the part TDLib downloads counts with the bytes
    /// already rebuilt, out of the whole file; other files are unchanged.
    #[test]
    fn a_part_of_a_file_in_parts_is_shown_as_the_whole_file() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut transfers = Transfers::default();
        let sink = seen.clone();
        transfers.set_hook(Some(Box::new(move |progress| {
            sink.lock().unwrap().push(progress)
        })));
        transfers.observe(&download(3, 100_000, 400_000));
        transfers.set_frame(Some(Frame {
            before: 800_000,
            part: 400_000,
            stored_part: None,
            whole: 1_500_000,
        }));
        assert_eq!(
            transfers.current().map(|p| (p.done, p.total)),
            Some((900_000, 1_500_000))
        );
        // The new value reached the window without a TDLib update.
        assert_eq!(
            seen.lock()
                .unwrap()
                .last()
                .copied()
                .flatten()
                .map(|p| p.done),
            Some(900_000)
        );
        // A download of another size is not part of the file.
        transfers.observe(&download(4, 50_000, 300_000));
        assert_eq!(
            transfers.current().map(|p| (p.done, p.total, p.files)),
            Some((950_000, 1_800_000, 2))
        );
        let mut finished = download(4, 300_000, 300_000);
        finished["file"]["local"]["is_downloading_active"] = json!(false);
        transfers.observe(&finished);
        transfers.set_frame(None);
        assert_eq!(
            transfers.current().map(|p| (p.done, p.total)),
            Some((100_000, 400_000))
        );
    }
}
