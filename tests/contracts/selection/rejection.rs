//! A definitive refusal retires only its own request. The last accepted
//! version and the last confirmed payload set can diverge across restarts.

#[path = "rejection/pinning.rs"]
mod pinning;
#[path = "rejection/replay.rs"]
mod replay;
#[path = "rejection/restore.rs"]
mod restore;

use super::*;
use ito_domain::DomainError;
use ito_engine::PlanError;
use ito_ports::{
    control::{Pending, SelectionControlStore},
    recovery::PayloadCustody,
    watch::{Filter, WatchStore},
};
use ito_runtime::RecoveryState;
use std::num::NonZeroU16;

fn assert_rejected(t: &Trial, pending: &Task, fallback: Option<SelectionStatus>) -> Task {
    let rejected = t.snapshot();
    let key = pending.latest_selection().expect("submitted");
    assert!(matches!(
        pending.selection(),
        Some(SelectionStatus::Pending(_))
    ));
    assert_eq!(rejected.latest_selection(), Some(key));
    assert_eq!(rejected.selection(), fallback);
    assert_eq!(
        rejected.confirmed_selection(),
        fallback.map(SelectionStatus::key)
    );
    assert_eq!(rejected.revision().get(), pending.revision().get() + 1);
    assert_eq!(rejected.control_version(), pending.control_version());
    assert_eq!(rejected.desired(), pending.desired());
    assert_eq!(rejected.writers(), pending.writers());
    let facts = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("settled");
    assert_eq!(facts.pending, None);
    assert_eq!(facts.task, rejected);
    assert_eq!(facts.claim, ito_ports::store::Claim::held_by(&rejected));
    let task = rejected.execution().task;
    let after: u64 = t.db.reader().query_row(
        "SELECT seq-1 FROM events WHERE task_id=?1 AND revision=?2 AND kind='selection_rejected'",
        [task.get(), rejected.revision().get()],
        |row| row.get(0),
    ).expect("rejection event");
    let filter = Filter::Task(task);
    let scan = t
        .host
        .store
        .scan(t.client.scope, filter, after, NonZeroU16::MIN)
        .expect("replay");
    let current = t
        .host
        .store
        .snapshot(t.client.scope, filter)
        .expect("public snapshot");
    assert_eq!(scan.changes, current.rows);
    assert_eq!(scan.changes.len(), 1);
    let row = &scan.changes[0];
    assert_eq!(row.latest_selection, Some(key));
    assert_eq!(row.selection, fallback);
    assert_eq!(row.revision, rejected.revision());
    assert_eq!(row.control_version, rejected.control_version());
    rejected
}

fn assert_idle(t: &Trial) {
    let before = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let sends = t.driver.sends.get();
    let inspections = t.driver.inspections.get();
    let worker = t.host.controls(&t.driver);
    assert_eq!(worker.drive(t.binding), Ok(Progress::Idle));
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Idle)
    );
    let page = t
        .host
        .recovery(&t.driver)
        .recover_page(None, NonZeroU16::MIN)
        .expect("recovery");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].state, Ok(RecoveryState::Retained));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
    assert_eq!(t.driver.sends.get(), sends);
    assert_eq!(t.driver.inspections.get(), inspections);
}

fn replace(current: &Selection, files: &[FileId]) -> Selection {
    current
        .replace(current.manifest_id(), current.selection_version(), files)
        .expect("edit")
}

fn confirm(t: &Trial, number: u64, selection: Selection) -> Task {
    let key = selection.key();
    let (_, confirmed) = verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(number),
        t.input(selection),
        Ok,
    );
    assert_eq!(confirmed.latest_selection(), Some(key));
    confirmed
}

#[test]
fn a_lost_refusal_blocks_edits_and_resume_until_the_original_action_is_resolved() {
    let t = Trial::new();
    let first = choice(&[file(7)]);
    let active = confirm(&t, 2, first.clone());
    let paused = t
        .host
        .service
        .submit(
            t.client
                .pause(3, active.execution().task, active.control_version()),
        )
        .expect("pause");
    let worker = t.host.controls(&t.driver);
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
    let edit = replace(&first, &[file(u64::MAX)]);
    let accepted = t
        .host
        .files(&t.root)
        .select(t.request(4), t.input(edit.clone()))
        .expect("edit");
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Idle)
    );
    t.host
        .service
        .submit(t.client.resume(5, paused.task, accepted.control_version))
        .expect("resume");
    let pending = t.snapshot();
    assert!(pending.writers().all_paused());
    t.driver.response.replace(Some(Outcome::NotApplied));
    t.driver.lose_reply.set(true);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    let refusal = t.driver.report();
    assert_eq!(
        t.host
            .store
            .control_snapshot(t.host.history, t.binding)
            .expect("uncertain")
            .pending,
        Some(Pending::Inspect {
            action: refusal.action,
            offset: 0
        })
    );
    let replacement = replace(&edit, &[file(7), file(u64::MAX)]);
    assert_eq!(
        t.host
            .files(&t.root)
            .select(t.request(6), t.input(replacement.clone())),
        Err(PlanError::Domain(DomainError::NotReady).into())
    );
    assert_eq!(t.snapshot(), pending);
    assert_eq!(t.counts(), (2, 2, 2, 2));
    assert_eq!(
        t.driver.probe(file(u64::MAX)),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(worker.drive(t.binding), Ok(Progress::NotApplied));
    let rejected = assert_rejected(&t, &pending, active.selection());
    assert!(rejected.writers().all_paused());
    assert_eq!(t.driver.inspections.get(), 1);
    assert_eq!(t.driver.sends.get(), 2);
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
    assert!(!t.snapshot().writers().all_paused());
    assert_idle(&t);
    confirm(&t, 6, replacement);
    assert_eq!(t.counts(), (3, 2, 2, 3));
}

#[test]
fn a_late_refusal_after_removal_retires_the_action_without_overriding_the_stop() {
    let mut t = Trial::new();
    let initial = choice(&[file(7)]);
    let request = t.request(2);
    let receipt = t
        .host
        .files(&t.root)
        .select(request, t.input(initial.clone()))
        .expect("pending");
    let worker = t.host.controls(&t.driver);
    t.driver.response.replace(Some(Outcome::NotApplied));
    t.driver.lose_reply.set(true);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    t.host
        .service
        .submit(t.client.remove(3, receipt.task, receipt.control_version))
        .expect("removed");
    let removed = t.snapshot();
    let before = t.db.totals();
    let refusal = t.driver.report();
    assert_eq!(worker.observe(refusal.clone()), Ok(Progress::NotApplied));
    assert_eq!(t.snapshot(), removed);
    assert_eq!(t.db.totals(), before);
    assert_eq!(t.driver.custody(), PayloadCustody::Detached);
    assert_eq!(t.host.files(&t.root).release(receipt.task), Ok(false));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Drained));
    assert_eq!(t.host.files(&t.root).release(receipt.task), Ok(true));
    let released = t.snapshot();
    assert_eq!(worker.observe(refusal), Ok(Progress::NotApplied));
    assert_eq!(
        t.host.files(&t.root).select(request, t.input(initial)),
        Ok(receipt)
    );
    assert_eq!(t.snapshot(), released);
    assert_eq!(t.counts(), (1, 1, 0, 1));
    assert_eq!(t.driver.sends.get(), 1);
    t.host.close();
    t.host = t.db.reopen();
    assert_eq!(t.snapshot(), released);
}
