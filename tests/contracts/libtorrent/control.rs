//! A persisted action is the only key for readback, including after
//! alert loss or an engine restart with the same live backend.

#[cfg(unix)]
#[path = "control/deletion.rs"]
mod deletion;
#[cfg(unix)]
#[path = "control/outage.rs"]
mod outage;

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
        Ok(Progress::PauseRequired)
    );
    use ito_ports::{
        store::SelectionRejection,
        watch::{Filter, WatchStore},
    };
    let filter = Filter::Task(id);
    let head = t
        .host
        .store
        .snapshot(t.client.scope, filter)
        .expect("public snapshot");
    let row = &head.rows[0];
    assert_eq!(
        row.selection_rejection,
        Some((
            row.latest_selection.expect("requested").selection_version,
            SelectionRejection::PauseRequired
        ))
    );
    let replay = t
        .host
        .store
        .scan(
            t.client.scope,
            filter,
            row.sequence.get() - 1,
            std::num::NonZeroU16::MIN,
        )
        .expect("replay");
    assert_eq!(replay.changes, head.rows);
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

#[test]
fn startup_can_inspect_an_undelivered_grant_but_only_the_original_sender_can_apply_it() {
    use ito_ports::control::{ControlDriver, Outcome, Proposal, StopPageRequest};

    let mut t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    t.host
        .service
        .submit(
            t.client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
    let proposed = t.snapshot();
    let grant = Proposal::for_binding(&proposed, t.binding).expect("motion");
    let action = t
        .host
        .store
        .begin_control(t.host.history, grant)
        .expect("record before delivery");
    t.host.close();
    t.host = t.db.reopen();
    for _ in 0..3 {
        let pending = t
            .host
            .store
            .control_snapshot(t.host.history, t.binding)
            .expect("recover");
        assert_eq!(
            pending.pending,
            Some(Pending::Inspect { action, offset: 0 })
        );
        assert_eq!(
            t.host.controls(&t.driver).drive(t.binding),
            Ok(Progress::Uncertain)
        );
        assert_eq!(t.snapshot(), proposed);
        assert!(!t.settle().paused);
    }
    let page = StopPageRequest {
        offset: 0,
        limit: 1,
    };
    let original = t.driver.control(action, page);
    assert_eq!(original.outcome, Outcome::Unknown);
    assert_eq!(t.drive(), Progress::Applied);
    assert!(t.settle().paused);
    assert_eq!(t.snapshot().revision().get(), proposed.revision().get() + 1);
    assert_eq!(t.driver.control(action, page).outcome, Outcome::Applied);
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Idle)
    );
    t.driver.close().expect("stop");
}
