//! Byte progress of the files TDLib is uploading or downloading, taken from
//! `updateFile` (#16, #25). It is observed in the ordered update consumer,
//! so it keeps moving while a long command holds the driver; a hook hands
//! every change to the frontend without waiting for that command.
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState {
    direction: Direction,
    done: u64,
    total: u64,
}

pub type ProgressHook = Box<dyn FnMut(Option<TransferProgress>) + Send>;

#[derive(Default)]
pub struct Transfers {
    files: BTreeMap<i64, FileState>,
    last: Option<TransferProgress>,
    hook: Option<ProgressHook>,
}

impl Transfers {
    pub fn set_hook(&mut self, hook: Option<ProgressHook>) {
        self.hook = hook;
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
            })
        } else if file["local"]["is_downloading_active"] == true {
            Some(FileState {
                direction: Direction::Download,
                done: file["local"]["downloaded_size"].as_u64().unwrap_or(0),
                total,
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
        let direction = if self
            .files
            .values()
            .any(|file| file.direction == Direction::Upload)
        {
            Direction::Upload
        } else if self.files.is_empty() {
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
        for file in self
            .files
            .values()
            .filter(|file| file.direction == direction)
        {
            progress.done += file.done.min(file.total.max(file.done));
            progress.total += file.total.max(file.done);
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
        transfers.observe(&upload(1, 100, 1000, true));
        transfers.observe(&upload(2, 0, 3000, true));
        transfers.observe(&upload(2, 0, 3000, true));
        assert_eq!(
            transfers.current(),
            Some(TransferProgress {
                direction: Direction::Upload,
                done: 100,
                total: 4000,
                files: 2
            })
        );
        transfers.observe(&upload(1, 1000, 1000, false));
        transfers.observe(&upload(2, 3000, 3000, false));
        assert_eq!(transfers.current(), None);
        // The repeated update did not notify twice; the end is reported.
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(seen.lock().unwrap().last(), Some(&None));
    }

    #[test]
    fn downloads_show_only_when_nothing_is_uploading() {
        let mut transfers = Transfers::default();
        let download = json!({"@type":"updateFile","file":{"id":9,"size":0,"expected_size":500,
            "local":{"is_downloading_active":true,"downloaded_size":200},
            "remote":{"is_uploading_active":false,"uploaded_size":0}}});
        transfers.observe(&download);
        assert_eq!(
            transfers.current(),
            Some(TransferProgress {
                direction: Direction::Download,
                done: 200,
                total: 500,
                files: 1
            })
        );
        transfers.observe(&upload(1, 10, 100, true));
        assert_eq!(
            transfers.current().map(|p| p.direction),
            Some(Direction::Upload)
        );
    }
}
