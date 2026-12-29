//! Byte progress of the files TDLib is uploading or downloading, taken from
//! `updateFile` (#16, #25). It is observed in the ordered update consumer,
//! so it keeps moving while a long command holds the driver; a hook hands
//! every change to the frontend without waiting for that command.
use gramvault_domain::OperationId;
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
    /// A file in parts is being uploaded, but no byte moves: the part sent is
    /// being read back, or the next one is being prepared.
    pub waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileState {
    direction: Direction,
    done: u64,
    total: u64,
    path: Option<String>,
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

fn path(file: &Value) -> Option<String> {
    file["local"]["path"]
        .as_str()
        .filter(|path| !path.is_empty())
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

impl Frame {
    /// Whether `file` is the part this frame is about.
    fn counts(&self, file: &FileState) -> bool {
        file.direction == Direction::Download && file.total == self.stored_part.unwrap_or(self.part)
    }
}

/// A file in parts being uploaded: as [`Frame`], for the part being sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadFrame {
    pub before: u64,
    pub part: u64,
    /// Bytes of the document sent: more than `part` when it is encrypted.
    pub stored_part: u64,
    pub whole: u64,
    /// Name of the staged document. TDLib may be given a copy with the user's
    /// name instead, in a folder named after the operation.
    pub staged: String,
}

/// An upload frame and the bytes of its part sent so far.
struct Sending {
    frame: UploadFrame,
    reached: u64,
}

impl Sending {
    /// Whether `file` is the part being sent. The size alone does not tell:
    /// the first parts of two large files have the same.
    fn sends(&self, id: &OperationId, file: &FileState) -> bool {
        file.direction == Direction::Upload
            && file.total == self.frame.stored_part
            && file.path.as_ref().is_some_and(|path| {
                path.contains(&self.frame.staged) || path.contains(&id.to_string())
            })
    }
}

/// Control documents (events, bootstrap, checkpoint roots) are a few KiB;
/// below this size a file is not shown, so the bar follows the user's files.
pub const MIN_SHOWN: u64 = 64 * 1024;

#[derive(Default)]
pub struct Transfers {
    files: BTreeMap<i64, FileState>,
    /// What is moving now: decisions such as whether to wait read this.
    last: Option<TransferProgress>,
    /// What the hook was told: also a file in parts between two parts.
    told: Option<TransferProgress>,
    hook: Option<ProgressHook>,
    frame: Option<Frame>,
    /// Bytes of the framed part TDLib has downloaded so far.
    reached: u64,
    /// The files in parts being uploaded. Only what the hook is told counts
    /// them: `last` stays about what TDLib is moving.
    sending: BTreeMap<OperationId, Sending>,
    /// The file an archive check reads (#124), by remote id, and how much of
    /// it is here: the user asked for no download, so the bar leaves it out.
    aside: Option<(String, u64)>,
}

impl Transfers {
    pub fn set_hook(&mut self, hook: Option<ProgressHook>) {
        self.hook = hook;
    }

    /// Sets or clears the frame of a file in parts being downloaded.
    pub fn set_frame(&mut self, frame: Option<Frame>) {
        if self.frame != frame {
            self.reached = 0;
        }
        self.frame = frame;
        self.publish();
    }

    /// Notes the part of a file in parts about to be sent, or being read back.
    /// The bytes sent so far stay when it is the same part.
    pub fn set_upload_frame(&mut self, id: OperationId, frame: UploadFrame) {
        if self.sending.get(&id).is_none_or(|now| now.frame != frame) {
            self.sending.insert(id, Sending { frame, reached: 0 });
            self.publish();
        }
    }

    pub fn upload_frames(&self) -> Vec<OperationId> {
        self.sending.keys().copied().collect()
    }

    /// The file is complete, cancelled or put off.
    pub fn end_upload_frame(&mut self, id: OperationId) {
        if self.sending.remove(&id).is_some() {
            self.publish();
        }
    }

    /// Leaves the file with this remote id out of the bar, or no file.
    pub fn set_aside(&mut self, unique_id: Option<String>) {
        if self.aside.as_ref().map(|(id, _)| id) != unique_id.as_ref() {
            if let Some(id) = &unique_id {
                self.files
                    .retain(|_, file| file.same_as.as_ref() != Some(id));
            }
            self.aside = unique_id.map(|id| (id, 0));
            self.publish();
        }
    }

    /// Bytes here of the file left out of the bar.
    pub fn aside_done(&self) -> u64 {
        self.aside.as_ref().map_or(0, |(_, done)| *done)
    }

    pub fn current(&self) -> Option<TransferProgress> {
        self.last
    }

    /// Bytes sent and size of the document TDLib is uploading for `operation`,
    /// whose staged copies are named after it; None when none is moving. Its
    /// small picture, sent before it, is the smaller of the two. A file in
    /// parts counts whole.
    pub fn uploading(&self, operation: OperationId) -> Option<(u64, u64)> {
        let name = operation.to_string();
        let moving = self
            .files
            .values()
            .filter(|file| file.direction == Direction::Upload)
            .filter(|file| file.path.as_ref().is_some_and(|path| path.contains(&name)))
            .map(|file| (file.done.min(file.total), file.total))
            .max_by_key(|(done, total)| (*total, *done))?;
        Some(match self.sending.get(&operation) {
            Some(Sending { frame, reached }) => {
                ((frame.before + reached).min(frame.whole), frame.whole)
            }
            None => moving,
        })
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
        if let Some((aside, done)) = self.aside.as_mut()
            && file["remote"]["unique_id"].as_str() == Some(aside)
            && file["remote"]["is_uploading_active"] != true
        {
            *done = file["local"]["downloaded_size"].as_u64().unwrap_or(0);
            return;
        }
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
                path: path(file),
                same_as: identity(file),
            })
        } else if file["local"]["is_downloading_active"] == true {
            Some(FileState {
                direction: Direction::Download,
                done: file["local"]["downloaded_size"].as_u64().unwrap_or(0),
                total,
                path: path(file),
                same_as: identity(file),
            })
        } else {
            None
        };
        match state {
            Some(state) => {
                self.reach(&state);
                self.files.insert(id, state);
            }
            None => {
                // The last report says how far it got.
                if let Some(ended) = self.files.remove(&id) {
                    let done = match ended.direction {
                        Direction::Upload => file["remote"]["uploaded_size"].as_u64(),
                        Direction::Download => file["local"]["downloaded_size"].as_u64(),
                    }
                    .unwrap_or(0);
                    self.reach(&FileState { done, ..ended });
                }
            }
        }
        self.publish();
    }

    /// Notes how far the framed part is, when `file` is that part.
    fn reach(&mut self, file: &FileState) {
        if let Some(frame) = self.frame
            && frame.counts(file)
        {
            self.reached = self.reached.max(file.done.min(frame.part));
        }
        for (id, sending) in &mut self.sending {
            if sending.sends(id, file) {
                sending.reached = sending.reached.max(file.done.min(sending.frame.part));
            }
        }
    }

    /// Hands a changed summary to the hook. Between two parts of a file
    /// nothing moves, which is not the end: the hook keeps the last value.
    fn publish(&mut self) {
        self.last = self.summary(|_| true);
        let next = self.upload_in_parts().or_else(|| {
            // The read back of a part is not a download to show.
            if self.sending.is_empty() {
                self.last
            } else {
                self.summary(|file| !self.reads_back(file))
            }
        });
        let next = next.or_else(|| {
            self.frame.map(|frame| TransferProgress {
                direction: Direction::Download,
                done: (frame.before + self.reached).min(frame.whole),
                total: frame.whole,
                files: 1,
                waiting: false,
            })
        });
        if next != self.told {
            self.told = next;
            if let Some(hook) = self.hook.as_mut() {
                hook(next);
            }
        }
    }

    /// Whether `file` is the download that verifies a part just sent.
    fn reads_back(&self, file: &FileState) -> bool {
        file.direction == Direction::Download
            && self.frame.is_none_or(|frame| !frame.counts(file))
            && self
                .sending
                .values()
                .any(|sending| file.total == sending.frame.stored_part)
    }

    /// The bar while a file in parts is being uploaded: whole files, also
    /// between two parts. None when there is none, or when only a download
    /// asked for by the user is moving.
    fn upload_in_parts(&self) -> Option<TransferProgress> {
        if self.sending.is_empty() {
            return None;
        }
        let others = self.summary(|file| {
            !self.reads_back(file) && !self.sending.iter().any(|(id, part)| part.sends(id, file))
        });
        let moving = self
            .last
            .is_some_and(|last| last.direction == Direction::Upload);
        let downloading = others.is_some_and(|others| others.direction == Direction::Download);
        if !moving && (downloading || self.frame.is_some()) {
            return None;
        }
        let mut progress = others
            .filter(|others| others.direction == Direction::Upload)
            .unwrap_or(TransferProgress {
                direction: Direction::Upload,
                done: 0,
                total: 0,
                files: 0,
                waiting: false,
            });
        for Sending { frame, reached } in self.sending.values() {
            progress.done += (frame.before + reached).min(frame.whole);
            progress.total += frame.whole;
            progress.files += 1;
        }
        progress.waiting = !moving;
        Some(progress)
    }

    /// The files `counts` accepts that are moving in one direction.
    /// Uploads win over downloads: the verification read after an upload is
    /// part of the same operation and should not replace its bar.
    fn summary(&self, counts: impl Fn(&FileState) -> bool) -> Option<TransferProgress> {
        let shown = || {
            self.files
                .values()
                .filter(|file| file.total >= MIN_SHOWN && counts(file))
        };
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
            waiting: false,
        };
        let mut counted = BTreeSet::new();
        for file in shown().filter(|file| file.direction == direction) {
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
            if let Some(frame) = self.frame.filter(|frame| frame.counts(file)) {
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
    fn each_operation_knows_its_own_upload() {
        let ids = [(); 3].map(|()| OperationId::new_random());
        let mut transfers = Transfers::default();
        let sent = |id: i64, name: String, done: u64, size: u64, active: bool| {
            let mut update = upload(id, done, size, active);
            update["file"]["local"]["path"] = json!(format!("C:\\staging\\{name}"));
            update
        };
        transfers.observe(&sent(1, format!("{}.named\\a.zip", ids[0]), 5, 100, true));
        transfers.observe(&sent(2, format!("{}.jpg", ids[1]), 9, 9, true));
        transfers.observe(&sent(3, format!("{}.ready", ids[1]), 0, 300, true));
        assert_eq!(
            ids.map(|id| transfers.uploading(id)),
            [Some((5, 100)), Some((0, 300)), None]
        );
        transfers.observe(&sent(
            1,
            format!("{}.named\\a.zip", ids[0]),
            100,
            100,
            false,
        ));
        assert_eq!(transfers.uploading(ids[0]), None);
        // The second part of a file in parts.
        let staged = format!("{}.p001.ready", ids[2]);
        let frame = UploadFrame {
            before: 500,
            part: 400,
            stored_part: 400,
            whole: 900,
            staged: staged.clone(),
        };
        transfers.set_upload_frame(ids[2], frame);
        assert_eq!(transfers.uploading(ids[2]), None);
        transfers.observe(&sent(4, staged, 100, 400, true));
        assert_eq!(transfers.uploading(ids[2]), Some((600, 900)));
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
                files: 2,
                waiting: false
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
    fn a_file_read_by_a_check_stays_out_of_the_bar() {
        let moving = |id: i64, name: &str, done: u64| {
            json!({"@type":"updateFile","file":{"id":id,"size":900_000,
                "local":{"is_downloading_active":true,"downloaded_size":done},
                "remote":{"is_uploading_active":false,"unique_id":name}}})
        };
        let mut transfers = Transfers::default();
        transfers.observe(&moving(1, "checked", 1_000));
        transfers.set_aside(Some("checked".into()));
        assert_eq!(transfers.current(), None);
        transfers.observe(&moving(1, "checked", 400_000));
        transfers.observe(&moving(2, "asked", 100_000));
        assert_eq!(transfers.current().map(|p| p.done), Some(100_000));
        assert_eq!(transfers.aside_done(), 400_000);
        // The user asks for the same file: it is theirs to see.
        transfers.set_aside(None);
        transfers.observe(&moving(1, "checked", 500_000));
        assert_eq!(transfers.current().map(|p| p.done), Some(600_000));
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
                files: 1,
                waiting: false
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

    /// Between two parts the bar jumped to 100% and came back: the window
    /// was told that nothing was moving, as at the end.
    #[test]
    fn between_two_parts_the_bar_keeps_its_value() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut transfers = Transfers::default();
        let sink = seen.clone();
        transfers.set_hook(Some(Box::new(move |progress: Option<TransferProgress>| {
            sink.lock().unwrap().push(progress.map(|p| p.done))
        })));
        let frame = |before| {
            Some(Frame {
                before,
                part: 400_000,
                stored_part: Some(400_500),
                whole: 800_000,
            })
        };
        let stop = |id, done| {
            let mut update = download(id, done, 400_500);
            update["file"]["local"]["is_downloading_active"] = json!(false);
            update
        };
        transfers.set_frame(frame(0));
        transfers.observe(&download(1, 100_000, 400_500));
        transfers.observe(&stop(1, 400_500));
        // Nothing moves, and decisions still see that.
        assert_eq!(transfers.current(), None);
        // The copy of a finished part goes: not the next part's bytes.
        transfers.set_frame(frame(400_000));
        transfers.observe(&stop(1, 0));
        transfers.observe(&download(2, 50_000, 400_500));
        transfers.observe(&stop(2, 400_500));
        transfers.set_frame(None);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                Some(0),
                Some(100_000),
                Some(400_000),
                Some(450_000),
                Some(800_000),
                None
            ]
        );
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

    fn part_sent(op: OperationId, id: i64, done: u64, active: bool) -> Value {
        let mut update = upload(id, done, 400_500, active);
        update["file"]["local"]["path"] = json!(format!("C:\\staging\\{op}.name\\film.mkv.001"));
        update
    }

    fn sending(before: u64) -> UploadFrame {
        UploadFrame {
            before,
            part: 400_000,
            stored_part: 400_500,
            whole: 800_000,
            staged: "blob.001.age".into(),
        }
    }

    /// With a real file of 2.2 GB the bar reached 98% of the first part and
    /// started again, and the minutes spent reading a part back had no bar.
    #[test]
    fn a_file_in_parts_goes_up_as_one_file() {
        let op = OperationId::new_random();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut transfers = Transfers::default();
        let sink = seen.clone();
        transfers.set_hook(Some(Box::new(move |progress: Option<TransferProgress>| {
            sink.lock()
                .unwrap()
                .push(progress.map(|p| (p.direction, p.done, p.total, p.files, p.waiting)))
        })));
        transfers.set_upload_frame(op, sending(0));
        transfers.observe(&part_sent(op, 1, 100_000, true));
        transfers.observe(&part_sent(op, 1, 400_500, false));
        // The read back is not shown as a download, nor sent again as progress.
        transfers.observe(&download(2, 200_000, 400_500));
        // Decisions still see what TDLib does.
        assert_eq!(
            transfers.current().map(|p| p.direction),
            Some(Direction::Download)
        );
        let mut ended = download(2, 400_500, 400_500);
        ended["file"]["local"]["is_downloading_active"] = json!(false);
        transfers.observe(&ended);
        transfers.set_upload_frame(op, sending(0));
        transfers.set_upload_frame(op, sending(400_000));
        transfers.observe(&part_sent(op, 3, 50_000, true));
        transfers.end_upload_frame(op);
        transfers.observe(&part_sent(op, 3, 50_000, false));
        let up = |done, waiting| Some((Direction::Upload, done, 800_000, 1, waiting));
        assert_eq!(
            *seen.lock().unwrap(),
            [
                up(0, true),
                up(100_000, false),
                up(400_000, true),
                up(450_000, false),
                Some((Direction::Upload, 50_000, 400_500, 1, false)),
                None
            ]
        );
    }

    /// Two large files have first parts of the same size.
    #[test]
    fn two_files_in_parts_do_not_take_each_others_bytes() {
        let (first, second) = (OperationId::new_random(), OperationId::new_random());
        let mut transfers = Transfers::default();
        transfers.set_upload_frame(first, sending(0));
        transfers.set_upload_frame(second, sending(400_000));
        transfers.observe(&part_sent(first, 1, 100_000, true));
        transfers.observe(&part_sent(second, 2, 200_000, true));
        // Another file going up at the same time counts on its own.
        transfers.observe(&upload(3, 10_000, 90_000, true));
        assert_eq!(
            transfers.told.map(|p| (p.done, p.total, p.files)),
            Some((710_000, 1_690_000, 3))
        );
        transfers.end_upload_frame(second);
        assert_eq!(transfers.sending[&first].reached, 100_000);
    }

    #[test]
    fn an_encrypted_part_is_known_by_its_staged_name() {
        let op = OperationId::new_random();
        let mut transfers = Transfers::default();
        transfers.set_upload_frame(op, sending(0));
        let mut update = upload(1, 300_000, 400_500, true);
        update["file"]["local"]["path"] = json!("/staging/blob.001.age");
        transfers.observe(&update);
        assert_eq!(
            transfers.told.map(|p| (p.done, p.total)),
            Some((300_000, 800_000))
        );
    }

    /// A download the user asked for has its bar while a part is read back.
    #[test]
    fn a_download_shows_while_a_part_sent_is_checked() {
        let op = OperationId::new_random();
        let mut transfers = Transfers::default();
        transfers.set_upload_frame(op, sending(0));
        transfers.observe(&download(1, 50_000, 400_500));
        transfers.observe(&download(2, 20_000, 300_000));
        assert_eq!(
            transfers.told.map(|p| (p.direction, p.done, p.total)),
            Some((Direction::Download, 20_000, 300_000))
        );
        transfers.observe(&part_sent(op, 3, 100_000, true));
        assert_eq!(
            transfers.told.map(|p| (p.direction, p.done, p.total)),
            Some((Direction::Upload, 100_000, 800_000))
        );
    }
}
