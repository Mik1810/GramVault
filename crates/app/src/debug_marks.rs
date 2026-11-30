//! Opt-in timing marks for diagnosing where background work waits. Written
//! only when `GRAMVAULT_DEBUG_TRACE` names a file; no payload, name or path
//! of user data is ever included, only the mark and operation ids.
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn mark(event: &str, detail: impl std::fmt::Display) {
    let Some(path) = std::env::var_os("GRAMVAULT_DEBUG_TRACE") else {
        return;
    };
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{ms} {event} {detail}");
    }
}

/// Fault injection for real recovery tests: when `GRAMVAULT_FAILPOINT`
/// names this point (`name`, or `name@n` for its n-th pass), the process
/// ends at once, as a crash or power loss would. Never set in normal use.
pub fn failpoint(name: &str) {
    static PASSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Ok(wanted) = std::env::var("GRAMVAULT_FAILPOINT") else {
        return;
    };
    if let Some(at) = failpoint_pass(&wanted, name) {
        let pass = PASSES.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if pass == at {
            mark("failpoint", name);
            std::process::abort();
        }
    }
}

/// The pass of `name` selected by `wanted`, if any.
fn failpoint_pass(wanted: &str, name: &str) -> Option<u64> {
    match wanted.split_once('@') {
        None => (wanted == name).then_some(1),
        Some((point, pass)) if point == name => pass.parse().ok().filter(|pass| *pass > 0),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::failpoint_pass;

    #[test]
    fn a_failpoint_names_its_point_and_pass() {
        assert_eq!(
            failpoint_pass("event_confirmed", "event_confirmed"),
            Some(1)
        );
        assert_eq!(
            failpoint_pass("event_confirmed@2", "event_confirmed"),
            Some(2)
        );
        assert_eq!(failpoint_pass("event_confirmed@0", "event_confirmed"), None);
        assert_eq!(failpoint_pass("other@2", "event_confirmed"), None);
        assert_eq!(failpoint_pass("event", "event_confirmed"), None);
    }
}
