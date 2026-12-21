//! A persisted action is the only key for readback, including after
//! alert loss or an engine restart with the same live backend.

use super::*;
use ito_domain::SelectionStatus;
use ito_ports::control::{ControlStore, Pending};

#[test]
fn lost_priority_alerts_require_an_independent_inventory_without_resending() {
    let mut t = Trial::new(pieces::metadata(), 1);
    let start = t.settle().loss_epoch;
    let selection = t.choose(&[file(2)]);
    let key = selection.key();
    let input = SelectionInput::new(t.binding, selection).expect("choice");
    t.host
        .files(&t.root)
        .select(t.request(2), input)
        .expect("accept");
    let worker = t.host.controls(&t.driver);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    let pending = || {
        t.host
            .store
            .control_snapshot(t.host.history, t.binding)
            .expect("plan")
            .pending
    };
    let original = pending();
    assert!(matches!(original, Some(Pending::Inspect { .. })));
    for _ in 0..64 {
        t.driver.post_stats(t.binding).expect("fill tiny queue");
    }
    assert_eq!(t.driver.post_stats(t.binding), Err(DriverError::Pending));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Uncertain));
    assert_eq!(pending(), original);
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Pending(key))
    );
    assert_eq!(
        t.driver.submit_piece(&t.snapshot(), 0, pieces::first()),
        Err(DriverError::Unauthorized)
    );

    t.host.close();
    t.host = t.db.reopen();
    let snapshot = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("recovered");
    assert_eq!(snapshot.pending, original);
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Confirmed(key))
    );
    assert!(t.settle().loss_epoch > start);
    t.driver
        .submit_piece(&t.snapshot(), 0, pieces::first())
        .expect("readback confirmed");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    t.driver.close().expect("close");
}

#[test]
fn pause_fences_work_and_a_late_change_cannot_replace_the_installed_data() {
    let t = Trial::new(pieces::metadata(), 64);
    let original = t.choose(&[file(2)]);
    let task = t.accept(2, original.clone());
    let id = task.execution().task;
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("enqueue");
    t.host
        .service
        .submit(t.client.pause(3, id, task.control_version()))
        .expect("pause");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(t.settle().paused);
    let paused = t.snapshot();
    assert_eq!(
        t.driver.submit_piece(&paused, 1, b"aaatail".to_vec()),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(
        t.driver.submit_piece(&task, 1, b"aaatail".to_vec()),
        Err(DriverError::Pending)
    );
    t.host
        .service
        .submit(t.client.resume(4, id, paused.control_version()))
        .expect("resume");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);

    let next = original
        .replace(
            original.manifest_id(),
            original.selection_version(),
            &[file(1)],
        )
        .expect("new set");
    let input = SelectionInput::new(t.binding, next).expect("bounded set");
    t.host
        .files(&t.root)
        .select(t.request(5), input)
        .expect("admitted");
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::NotApplied)
    );
    let restored = t.snapshot();
    assert_eq!(
        restored.selection(),
        Some(SelectionStatus::Confirmed(original.key()))
    );
    t.driver
        .submit_piece(&restored, 1, b"aaatail".to_vec())
        .expect("old pins still active");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, 1), Ok(true));
    t.driver.close().expect("close");
}

#[test]
fn a_grant_during_alert_loss_waits_for_readiness_and_executes_once() {
    let t = Trial::new(pieces::metadata(), 1);
    let before = t.settle().loss_epoch;
    for _ in 0..64 {
        t.driver.post_stats(t.binding).expect("fill queue");
    }
    let task = t.confirm(&[file(2)]);
    assert!(t.settle().loss_epoch > before);
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("authorized once");
    assert_eq!(t.settle().piece, PieceState::Idle);
    t.driver.close().expect("close");
}
