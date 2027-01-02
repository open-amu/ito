//! Policy edits cannot dismiss a failed repair or consume its retry.
//! Step the admission handoff without a background worker.

use super::*;
use crate::fixture::{add, unscheduled};
use ito_domain::{SharingGoal, SharingPolicy};

#[test]
fn a_late_scan_of_an_intermediate_policy_cannot_consume_the_suspension() {
    let _sessions = crate::fixture::sessions();
    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    let shared = &app.shared;
    let original = app.task(id).expect("queued");
    for _ in 0..3 {
        shared.parking.damaged(&original, Instant::now());
    }
    let oldest = shared.delivery_snapshot(id);
    app.configure_task(
        id,
        crate::TaskEdit::Sharing(SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)),
        None,
    )
    .expect("enable");
    let stale = shared.delivery_snapshot(id);
    app.configure_task(id, crate::TaskEdit::Sharing(SharingPolicy::Disabled), None)
        .expect("disable");
    let mut owner = crate::coordinator::Coordinator::default();
    assert_eq!(owner.admit(shared, stale), Ok(None));
    assert_eq!(owner.admit(shared, shared.delivery_snapshot(id)), Ok(None));
    let latest = app.task(id).expect("disabled");
    assert_eq!(
        shared.parking.get(&latest),
        Report::Waiting(Parked::Damaged)
    );
    assert_eq!(owner.admit(shared, oldest), Ok(None));
    let started = owner.slots.active(id);
    shared.stop();
    owner.slots.join(shared).expect("join");
    shared.announcers.join().expect("join");
    assert!(!started, "an outdated scan admitted the suspended writer");
}

#[test]
fn a_policy_only_edit_does_not_reset_failed_repairs_or_suppress_resume() {
    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    let shared = &app.shared;
    let parking = &shared.parking;
    let original = app.task(id).expect("queued");
    let now = Instant::now();
    for _ in 0..3 {
        parking.damaged(&original, now);
    }
    let blocked = Report::Waiting(Parked::Damaged);
    assert_eq!(parking.get(&original), blocked);
    app.configure_task(
        id,
        crate::TaskEdit::Sharing(SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)),
        None,
    )
    .expect("enable while blocked");
    let first = app.task(id).expect("first edit");
    parking
        .carry_settings(&shared.store, &first)
        .expect("admission");
    assert_eq!(parking.get(&first), blocked);
    parking.set(&original, Report::Idle);
    assert_eq!(parking.get(&first), blocked);
    let second = app
        .configure_task(id, crate::TaskEdit::Sharing(SharingPolicy::Disabled), None)
        .expect("disable");
    assert_eq!(app.resume(id, Some(second)), Ok(second));
    let current = app.task(id).expect("explicit retry");
    assert_eq!(parking.get(&current), Report::Waiting(Parked::Retry));
    parking.damaged(&current, now);
    assert_eq!(
        parking.get(&current),
        Report::Waiting(Parked::Recheck {
            since: now,
            delay: Duration::from_secs(1)
        })
    );
    app.pause(id, None).expect("new control");
    let edited = app.task(id).expect("paused");
    parking
        .carry_settings(&shared.store, &edited)
        .expect("pause");
    assert_eq!(parking.get(&edited), Report::Idle);
    shared.stop();
    shared.announcers.join().expect("join");
}

#[test]
fn a_mixed_suffix_of_edits_cannot_open_a_new_repair_window() {
    use crate::{FileId, QueueMove, TaskEdit, TaskLimits};

    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    let _anchor = add(&app, 2);
    let shared = &app.shared;
    let original = app.task(id).expect("queued");
    let now = Instant::now();
    for _ in 0..3 {
        shared.parking.damaged(&original, now);
    }
    let mut version = original.control_version();
    for edit in [
        TaskEdit::Queue(QueueMove::Back),
        TaskEdit::Limits(TaskLimits::new(Some(1), None, None).expect("cap")),
        TaskEdit::Sharing(SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)),
        TaskEdit::Prefer(vec![FileId::new(2).expect("selected")]),
    ] {
        let next = app.configure_task(id, edit, Some(version)).expect("accept");
        assert_eq!(next.get(), version.get() + 1);
        version = next;
    }
    let after = app.task(id).expect("updated");
    let blocked = Report::Waiting(Parked::Damaged);
    assert_eq!(
        shared.parking.carry_settings(&shared.store, &after),
        Ok(blocked.clone())
    );
    assert_eq!(shared.parking.get(&after), blocked);
    assert_eq!(app.resume(id, Some(version)), Ok(version));
    assert_eq!(shared.parking.get(&after), Report::Waiting(Parked::Retry));
    shared.stop();
    shared.announcers.join().expect("join");
}
