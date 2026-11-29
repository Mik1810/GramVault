use super::*;
use crate::operations::ProgressCoalescer;
use std::time::Instant;

fn key(n: u128, priority: u8, second: u32) -> JobKey {
    JobKey {
        priority,
        created_at: Timestamp::parse(&format!("2026-11-07T10:00:{second:02}Z")).unwrap(),
        id: OperationId::from_uuid(uuid::Uuid::from_u128(
            0x2000_0000_0000_4000_8000_0000_0000_0000 + n,
        ))
        .unwrap(),
    }
}

fn drain(queue: &mut ReadyQueue, lane: Lane) -> Vec<OperationId> {
    std::iter::from_fn(|| queue.pop(lane)).collect()
}

#[test]
fn order_is_priority_then_age_then_id_and_is_stable_across_rebuilds() {
    let keys = [
        key(5, 1, 3),
        key(4, 1, 1),
        key(3, 2, 9),
        key(2, 1, 1),
        key(1, 1, 2),
    ];
    let expected = vec![keys[2].id, keys[3].id, keys[1].id, keys[4].id, keys[0].id];
    for rotation in 0..keys.len() {
        // No fairness pick within five pops, so the pure key order shows.
        let mut queue = ReadyQueue::new(u32::MAX);
        for k in keys.iter().cycle().skip(rotation).take(keys.len()) {
            queue.ready(k.clone(), Lane::Upload);
        }
        assert_eq!(drain(&mut queue, Lane::Upload), expected);
    }
}

#[test]
fn replacing_or_forgetting_a_job_never_dispatches_it_twice() {
    let mut queue = ReadyQueue::new(4);
    let a = key(1, 1, 1);
    let b = key(2, 1, 2);
    queue.ready(a.clone(), Lane::Prepare);
    queue.ready(a.clone(), Lane::Prepare);
    queue.ready(b.clone(), Lane::Prepare);
    queue.ready(b.clone(), Lane::Upload); // moved to another lane
    assert_eq!(drain(&mut queue, Lane::Prepare), vec![a.id]);
    assert_eq!(drain(&mut queue, Lane::Upload), vec![b.id]);
    queue.ready(a.clone(), Lane::Prepare);
    queue.forget(a.id);
    assert!(queue.pop(Lane::Prepare).is_none());
}

#[test]
fn timers_never_release_a_job_early() {
    let mut queue = ReadyQueue::new(4);
    let a = key(1, 1, 1);
    queue.at(a.clone(), 1_000, Lane::Upload);
    assert!(queue.promote(999).is_empty());
    assert!(queue.pop(Lane::Upload).is_none());
    assert_eq!(queue.next_due(), Some(1_000));
    assert!(queue.promote(1_000).is_empty());
    assert_eq!(queue.pop(Lane::Upload), Some(a.id));
    // A superseded timer is ignored.
    queue.at(a.clone(), 2_000, Lane::Upload);
    queue.at(a.clone(), 5_000, Lane::Upload);
    queue.promote(4_999);
    assert!(queue.pop(Lane::Upload).is_none());
    queue.promote(5_000);
    assert_eq!(queue.pop(Lane::Upload), Some(a.id));
}

#[test]
fn refresh_timers_and_parked_jobs_are_reloaded_not_dispatched() {
    let mut queue = ReadyQueue::new(4);
    let parked = key(1, 1, 1);
    let peer = key(2, 1, 2);
    queue.park(parked.clone(), ParkReason::Dependencies, 60_000);
    queue.park(peer.clone(), ParkReason::Peer, 60_000);
    assert!(queue.pop(Lane::Prepare).is_none());
    assert_eq!(queue.unpark(ParkReason::Peer), vec![peer.id]);
    assert!(queue.unpark(ParkReason::Peer).is_empty());
    assert_eq!(queue.promote(60_000), vec![parked.id]);
    assert!(queue.promote(60_000).is_empty());
    assert!(!queue.is_queued(parked.id));
}

#[test]
fn urgent_streams_do_not_starve_normal_jobs() {
    let mut queue = ReadyQueue::new(4);
    let normal = key(0, 1, 0);
    queue.ready(normal.clone(), Lane::Upload);
    let mut picks = Vec::new();
    for n in 1..=12 {
        // A new urgent job arrives before every pick.
        queue.ready(key(n, 32, 30), Lane::Upload);
        picks.push(queue.pop(Lane::Upload).unwrap());
    }
    let position = picks.iter().position(|id| *id == normal.id).unwrap();
    assert!(position < 4, "normal job served at pick {position}");
    assert_eq!(picks.iter().filter(|id| **id == normal.id).count(), 1);
}

#[test]
fn the_live_tdlib_adapter_fits_the_scheduler() {
    // TdDocuments borrows the LiveSession; jobs therefore run as local
    // futures instead of spawned 'static tasks.
    fn transport<T: UploadTransport + Sync>() {}
    transport::<crate::transfers::TdDocuments<'static>>();
}

#[test]
fn ui_progress_is_coalesced_per_operation() {
    let mut ui = ProgressCoalescer::default();
    let a = key(1, 1, 1).id;
    let b = key(2, 1, 1).id;
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    assert_eq!(ui.offer(a, 10, at(0), false), Some(10));
    assert_eq!(ui.offer(b, 5, at(1), false), Some(5));
    assert_eq!(ui.offer(a, 20, at(50), false), None);
    assert_eq!(ui.offer(a, 30, at(99), false), None);
    assert_eq!(ui.offer(a, 40, at(100), false), Some(40));
    assert_eq!(ui.offer(a, 40, at(500), false), None, "unchanged value");
    assert_eq!(ui.offer(a, 41, at(101), true), Some(41), "phase change");
    ui.finish(a);
    assert_eq!(ui.offer(a, 0, at(102), false), Some(0));
}

#[test]
fn an_upload_parked_for_its_peer_never_wakes_itself() {
    // Waking peers after parking would re-dispatch the same job at once and
    // run_until_idle would spin forever (seen with the same file queued twice).
    assert!(!releases_peers(
        Lane::Upload,
        &Outcome::Park(ParkReason::Peer)
    ));
    assert!(releases_peers(Lane::Upload, &Outcome::Refresh));
    assert!(releases_peers(Lane::Upload, &Outcome::Reconcile));
    assert!(releases_peers(
        Lane::Upload,
        &Outcome::Park(ParkReason::Dependencies)
    ));
    assert!(!releases_peers(Lane::Prepare, &Outcome::Refresh));
}
