//! How a transfer is going, on standard error: standard output holds only the
//! result. In a terminal one line is written over; elsewhere, as in a log, a
//! line every few seconds.
use gramvault_app::transfer_progress::{Direction, ProgressHook, TransferProgress};
use std::{
    io::{IsTerminal, Write},
    time::{Duration, Instant},
};

const IN_TERMINAL: Duration = Duration::from_millis(200);
const IN_LOG: Duration = Duration::from_secs(5);

/// For a command that uploads, `uploads`, what comes down is what it sent,
/// read back to check it.
pub(super) fn hook(uploads: bool) -> ProgressHook {
    let terminal = std::io::stderr().is_terminal();
    let pause = if terminal { IN_TERMINAL } else { IN_LOG };
    let mut told: Option<Instant> = None;
    // The latest, when it came too soon to be told.
    let mut held: Option<String> = None;
    let mut open = false;
    // Nobody reading it is no reason to stop.
    Box::new(move |progress| {
        let mut out = std::io::stderr().lock();
        let mut tell = |text: &str| {
            if terminal {
                let _ = write!(out, "\r{text}\x1b[K");
                let _ = out.flush();
            } else {
                let _ = writeln!(out, "{text}");
            }
        };
        let Some(progress) = progress else {
            if let Some(text) = held.take() {
                tell(&text);
            }
            if std::mem::take(&mut open) && terminal {
                let _ = writeln!(out);
            }
            return;
        };
        let text = line(&progress, uploads);
        let whole = progress.done >= progress.total;
        if !whole && told.is_some_and(|at| at.elapsed() < pause) {
            held = Some(text);
            return;
        }
        held = None;
        told = Some(Instant::now());
        open = true;
        tell(&text);
    })
}

fn line(progress: &TransferProgress, uploads: bool) -> String {
    let what = match progress.direction {
        _ if progress.waiting => "Checking",
        Direction::Download if uploads => "Checking",
        Direction::Upload => "Uploading",
        Direction::Download => "Downloading",
    };
    let mb = |bytes: u64| bytes as f64 / 1_000_000.0;
    format!(
        "{what} {:.1} / {:.1} MB",
        mb(progress.done),
        mb(progress.total)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_what_moves_and_how_much() {
        let mut progress = TransferProgress {
            direction: Direction::Upload,
            done: 12_340_000,
            total: 20_000_000,
            files: 1,
            waiting: false,
        };
        assert_eq!(line(&progress, true), "Uploading 12.3 / 20.0 MB");
        progress.waiting = true;
        assert_eq!(line(&progress, true), "Checking 12.3 / 20.0 MB");
        progress.waiting = false;
        progress.direction = Direction::Download;
        assert_eq!(line(&progress, true), "Checking 12.3 / 20.0 MB");
        assert_eq!(line(&progress, false), "Downloading 12.3 / 20.0 MB");
    }
}
