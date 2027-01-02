//! A pin failure before the send leaves the requested files pending.
//! Only the previous picker, if any, can be flushed during retirement.

use super::*;
use crate::interleaved::{Interleaved, SyncPoint};

#[test]
fn an_unavailable_first_choice_retires_without_sending_or_rejecting_it() {
    let t = Trial::new();
    retire(&t, t.request(2), choice(&[file(u64::MAX)]));
}

#[test]
fn an_unavailable_replacement_retires_after_flushing_only_the_prior_choice() {
    for sealed in [false, true] {
        let t = installed();
        pause(&t);
        assert_eq!(
            t.host.controls(&t.driver).drive(t.binding),
            Ok(Progress::Applied)
        );
        if sealed {
            t.host
                .checkpoints(&Observer::new(&t))
                .capture(t.binding)
                .expect("prior meter");
        }
        assert_eq!(t.snapshot().checkpoint_serial().is_some(), sealed);
        let first = choice(&[file(7)]);
        let replacement = first
            .replace(
                first.manifest_id(),
                first.selection_version(),
                &[file(u64::MAX)],
            )
            .expect("change files");
        retire(&t, t.request(4), replacement);
    }
}

fn retire(t: &Trial, request: Request, selected: Selection) {
    let h = &t.host;
    let prior = t.snapshot().confirmed_selection();
    let sends = t.driver.sends.get();
    let receipt = h
        .files(&t.root)
        .select(request.clone(), t.input(selected.clone()))
        .expect("requested");
    let task = receipt.task;
    let before = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let turns = std::cell::Cell::new(0);
    let blocked = Interleaved {
        root: &t.root,
        interrupt: &|point| {
            let turn = turns.get();
            turns.set(turn + 1);
            match turn {
                0 | 1 => {
                    assert_eq!(point, SyncPoint::BeforePin);
                    Err(StoreFailure::Unavailable)
                }
                2 | 3 => {
                    assert_eq!(point, SyncPoint::BeforeDrain);
                    Ok(())
                }
                _ => panic!("unexpected file access during retirement"),
            }
        },
    };
    let controls = h.controls(&t.driver);
    for _ in 0..2 {
        assert_eq!(
            controls.drive_selection(t.binding, &blocked),
            Err(WorkerError::PayloadPinUnavailable {
                binding: t.binding,
                selection: selected.key(),
            })
        );
    }
    assert_eq!(turns.get(), 2);
    let facts = h
        .store
        .control_snapshot(h.history, t.binding)
        .expect("no grant");
    assert!(facts.pending.is_none());
    assert_eq!(facts.task, before);
    assert_eq!(
        before.selection(),
        Some(SelectionStatus::Pending(selected.key()))
    );
    assert_eq!(before.confirmed_selection(), prior);
    assert_eq!(t.driver.sends.get(), sends);
    assert_eq!(t.counts(), counts);
    assert_eq!(t.db.totals(), totals);

    let sessions = Sessions::new(t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let mut step = || worker.retire(task, successor(t), &blocked);
    // A closure statement cannot replace the physical drain. Keep the
    // descriptor open until the failed drain proves that no claim moved.
    sessions.held.set(true);
    assert_eq!(step(), Err(StoreFailure::Busy.into()));
    assert_eq!(turns.get(), 3);
    let mut calls = vec![(t.binding, "pause")];
    if prior.is_some() {
        calls.push((t.binding, "flush"));
    }
    calls.push((t.binding, "close"));
    assert_eq!(*sessions.calls.borrow(), calls);
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
    t.driver.retire();
    let next = step().expect("exclusive custody without pinning the requested files");
    assert_eq!(turns.get(), 4);
    assert_eq!(*sessions.calls.borrow(), calls);
    check_handoff(t, &before, totals, next);
    let retired = t.snapshot();
    assert!(retired.needs_full_recheck());
    assert_eq!(retired.recorded_progress(), None);
    assert_eq!(retired.confirmed_selection(), None);
    assert!(matches!(
        retired.selection(),
        Some(SelectionStatus::Pending(_))
    ));
    assert_eq!(t.counts().2, counts.2);
    assert_eq!(t.counts().3, counts.3);
    assert_eq!(t.driver.sends.get(), sends);
    h.store.close().expect("close");
    let reopened = t.db.reopen();
    assert_eq!(reopened.snapshot(t.client.scope, task), retired);
    assert_eq!(
        reopened.files(&t.root).select(request, t.input(selected)),
        Ok(receipt)
    );
    if retired.desired() == Desired::Paused {
        reopened
            .service
            .submit(t.client.resume(5, task, retired.control_version()))
            .expect("resume after custody transfer");
    }
    let binding_id = BindingId::new(42).expect("new writer");
    let driver = Driver::with_writer(next.session, binding_id);
    let attempt = reopened
        .delivery(&driver)
        .dispatch_files(task, &t.root)
        .expect("fresh grant");
    assert_eq!(attempt.execution, next);
    let fresh = Binding {
        attempt,
        id: binding_id,
    };
    let controls = reopened.controls(&driver);
    assert_eq!(controls.drive(fresh), Ok(Progress::Applied));
    assert_eq!(
        controls.drive_selection(fresh, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(driver.probe(file(u64::MAX)), Ok(()));
    assert_eq!(driver.probe(file(7)), Err(StoreFailure::Unauthorized));
    let confirmed = reopened.snapshot(t.client.scope, task);
    assert!(confirmed.rechecking());
    assert!(confirmed.writers().all_paused());
    assert_eq!(confirmed.checkpoint_serial(), None);
    driver.retire();
    reopened.close();
}

#[test]
fn a_later_choice_cannot_borrow_closure_observed_before_it_was_requested() {
    let t = Trial::new();
    let h = &t.host;
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let task = t.snapshot().execution().task;
    let mut step = || worker.retire(task, successor(&t), &t.root);
    sessions.held.set(true);
    assert_eq!(step(), Err(StoreFailure::Busy.into()));
    assert_eq!(sessions.calls.borrow().len(), 2);
    h.files(&t.root)
        .select(t.request(2), t.input(choice(&[file(7)])))
        .expect("accepted during the drain");
    let before = t.snapshot();
    let totals = t.db.totals();
    t.driver.retire();
    assert_eq!(step(), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(sessions.calls.borrow().len(), 2);
}

#[test]
fn a_pause_not_yet_sent_retires_the_installed_picker_without_sealing() {
    retire_paused(false, false);
}

#[test]
fn a_resume_while_draining_an_unsent_pause_never_requires_another_seal() {
    for sampled in [false, true] {
        retire_paused(true, sampled);
    }
}

fn retire_paused(resume: bool, sampled: bool) {
    let t = installed();
    let h = &t.host;
    if sampled {
        h.checkpoints(&Observer::new(&t))
            .periodic(t.binding)
            .expect("running sample");
    }
    pause(&t);
    let before = t.snapshot();
    assert_eq!(before.desired(), Desired::Paused);
    assert_eq!(before.writers().binding_paused(t.binding), Some(false));
    let totals = t.db.totals();
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let task = before.execution().task;
    let mut step = || worker.retire(task, successor(&t), &t.root);
    sessions.held.set(true);
    assert_eq!(step(), Err(StoreFailure::Busy.into()));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    if resume {
        h.service
            .submit(t.client.resume(4, task, before.control_version()))
            .expect("late resume");
    }
    let latest = t.snapshot();
    let totals = t.db.totals();
    t.driver.retire();
    let next = step().expect("retry only the drain");
    check_handoff(&t, &latest, totals, next);
    assert!(t.snapshot().needs_full_recheck());
    assert_eq!(
        t.snapshot().latest_selection(),
        before.confirmed_selection()
    );
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "close")
        ]
    );
}

#[test]
fn resuming_during_a_busy_close_still_requires_the_original_writer_after_an_unsent_pause() {
    let t = installed();
    let h = &t.host;
    pause(&t);
    let before = t.snapshot();
    let task = before.execution().task;
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let mut step = || worker.retire(task, successor(&t), &t.root);
    sessions.closing.set(true);
    assert_eq!(step(), Err(StoreFailure::Busy.into()));
    assert_eq!(t.snapshot(), before);
    h.service
        .submit(t.client.resume(4, task, before.control_version()))
        .expect("resume before closure");
    let current = t.snapshot();
    let totals = t.db.totals();
    sessions.mismatch.set(true);
    assert_eq!(step(), Err(StoreFailure::UnmatchedBinding.into()));
    assert_eq!(t.snapshot(), current);
    assert_eq!(t.db.totals(), totals);
    let next = step().expect("original writer stopped");
    check_handoff(&t, &current, totals, next);
    assert_eq!(t.snapshot().desired(), Desired::Run);
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "close"),
            (t.binding, "close"),
            (t.binding, "close"),
        ]
    );
}

#[test]
fn a_changed_path_after_flushing_an_unsent_pause_requires_explicit_unsealed_closure() {
    let t = installed();
    let h = &t.host;
    pause(&t);
    let before = t.snapshot();
    let totals = t.db.totals();
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let task = before.execution().task;
    let mut step = || worker.retire(task, successor(&t), &t.root);
    sessions.closing.set(true);
    assert_eq!(step(), Err(StoreFailure::Busy.into()));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    sessions.changed_paths.set(true);
    let next = step().expect("explicit retirement");
    check_handoff(&t, &before, totals, next);
    assert!(t.snapshot().needs_full_recheck());
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "close"),
            (t.binding, "close"),
            (t.binding, "unsealed")
        ]
    );
}

#[test]
fn a_failed_initial_flush_requires_separate_closure_before_the_first_picker() {
    let t = Trial::new();
    let h = &t.host;
    let receipt = h
        .files(&t.root)
        .select(t.request(2), t.input(choice(&[file(7)])))
        .expect("request");
    let before = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    sessions.pause_error.set(Some(StoreFailure::Unauthorized));
    let mut step = || worker.retire(receipt.task, successor(&t), &t.root);
    assert_eq!(step(), Err(StoreFailure::Unauthorized.into()));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
    assert_eq!(
        *sessions.calls.borrow(),
        [(t.binding, "pause"), (t.binding, "unsealed")]
    );
    sessions.changed_paths.set(true);
    let next = step().expect("driver joined with no sample");
    assert_eq!(
        *sessions.calls.borrow(),
        [
            (t.binding, "pause"),
            (t.binding, "unsealed"),
            (t.binding, "unsealed")
        ]
    );
    check_handoff(&t, &before, totals, next);
    assert_eq!(t.snapshot().latest_selection(), before.latest_selection());
    assert!(t.snapshot().needs_full_recheck());
    h.store.close().expect("close");
}

#[cfg(unix)]
#[test]
fn a_missing_root_delays_custody_without_masking_a_driver_failure() {
    use std::fs;
    let t = Trial::new();
    let h = &t.host;
    let before = t.snapshot();
    let task = before.execution().task;
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let mut step = || worker.retire(task, successor(&t), &t.root);
    let totals = t.db.totals();
    let away = ito_contracts::ManagedDir::new().expect("scratch");
    let saved = away.path().join("output");
    let original = t._dir.path();
    fs::rename(original, &saved).expect("offline before pause");
    let blocked = step();
    fs::rename(&saved, original).expect("back before caller handles failure");
    assert_eq!(blocked, Err(StoreFailure::Busy.into()));
    assert!(sessions.calls.borrow().is_empty());
    sessions.pause_error.set(Some(StoreFailure::Unavailable));
    assert_eq!(step(), Err(StoreFailure::Unavailable.into()));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    sessions.held.set(true);
    assert_eq!(step(), Err(StoreFailure::Busy.into()));
    t.driver.retire();
    fs::rename(original, &saved).expect("offline after close");
    let blocked = step();
    fs::rename(saved, original).expect("return original root");
    assert_eq!(blocked, Err(StoreFailure::Busy.into()));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    let next = step().expect("retry only custody");
    assert_eq!(
        *sessions.calls.borrow(),
        [
            (t.binding, "pause"),
            (t.binding, "pause"),
            (t.binding, "close")
        ]
    );
    check_handoff(&t, &before, totals, next);
    h.store.close().expect("close");
}
