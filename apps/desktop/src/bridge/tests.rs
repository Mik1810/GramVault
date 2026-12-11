use super::*;

#[test]
fn restarting_the_command_bus_does_not_reuse_command_ids() {
    let (first, _first_queue) = CommandBus::new(1);
    let (second, _second_queue) = CommandBus::new(1);
    let Submit::Accepted(first_id) = first.submit(()) else {
        panic!("first submission")
    };
    let Submit::Accepted(second_id) = second.submit(()) else {
        panic!("second submission")
    };
    assert!(first_id < second_id);
}
use std::time::Instant;

#[tokio::test]
async fn a_full_queue_answers_busy_at_once_and_ids_are_unique() {
    let (bus, mut queue) = CommandBus::<&'static str>::new(2);
    let first = bus.submit("rename");
    let second = bus.submit("move");
    let started = Instant::now();
    assert_eq!(bus.submit("trash"), Submit::Busy);
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "never blocks"
    );
    let (Submit::Accepted(a), Submit::Accepted(b)) = (first, second) else {
        panic!("first two accepted");
    };
    assert_ne!(a, b);
    assert_eq!(queue.next().await, Some((a, "rename")));
    assert!(matches!(bus.submit("again"), Submit::Accepted(_)));
    queue.close();
    assert_eq!(bus.submit("late"), Submit::Closed);
}

#[tokio::test]
async fn acceptance_and_commit_are_distinct_events() {
    let (bus, mut queue) = CommandBus::<u8>::new(4);
    let mut events = bus.subscribe();
    let mut model = ViewModel::default();
    let Submit::Accepted(id) = model.submitted(bus.submit(7), "Rinomina") else {
        panic!("accepted");
    };
    assert_eq!(model.pending.get(&id).map(String::as_str), Some("Rinomina"));
    let (received, _) = queue.next().await.unwrap();
    queue.emit(CoreEvent::Accepted { id: received });
    queue.emit(CoreEvent::Committed { id: received });
    let accepted = events.recv().await.unwrap();
    assert!(
        !model.on_event(&accepted),
        "acceptance alone does not refresh"
    );
    assert!(model.pending.contains_key(&id));
    let committed = events.recv().await.unwrap();
    assert!(model.on_event(&committed));
    assert!(model.pending.is_empty());
}

#[test]
fn responses_of_superseded_views_never_replace_the_current_one() {
    let mut model = ViewModel::default();
    let folder_a = NodeId::new_random();
    let folder_b = NodeId::new_random();
    let first = model.navigate(Some(folder_a));
    model.toggle(folder_a);
    let second = model.navigate(Some(folder_b));
    assert!(model.selection.is_empty(), "selection belongs to a folder");
    let third = model.search("rep");
    // The slow answer for folder A arrives last and is dropped.
    assert_eq!(
        model.accept(third, vec![folder_b], "search"),
        Some("search")
    );
    assert_eq!(model.accept(first, vec![folder_a], "folder A"), None);
    assert_eq!(model.accept(second, vec![folder_b], "folder B"), None);
    assert_eq!(model.breadcrumb, vec![folder_b]);

    let gate = ViewGate::default();
    let old = gate.begin();
    let new = gate.begin();
    assert!(!gate.is_current(old) && gate.is_current(new));
    assert!(!gate.observe(old), "older generation can be skipped");
    assert!(gate.observe(new + 5));
    assert!(gate.is_current(new + 5));
}

#[tokio::test]
async fn shutdown_runs_steps_in_order_and_forces_a_hung_step() {
    let clean = shutdown(
        vec![
            ("stop_jobs", Box::pin(async {}) as Step),
            ("save_state", Box::pin(async {})),
            ("close_tdlib", Box::pin(async {})),
            ("close_catalog", Box::pin(async {})),
        ],
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(
        clean.completed,
        vec!["stop_jobs", "save_state", "close_tdlib", "close_catalog"]
    );
    assert_eq!(clean.forced, None);
    let started = Instant::now();
    let forced = shutdown(
        vec![
            ("stop_jobs", Box::pin(async {}) as Step),
            ("close_tdlib", Box::pin(std::future::pending())),
            ("close_catalog", Box::pin(async {})),
        ],
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(forced.completed, vec!["stop_jobs"]);
    assert_eq!(forced.forced, Some("close_tdlib"));
    assert!(started.elapsed() < Duration::from_secs(2));
}
