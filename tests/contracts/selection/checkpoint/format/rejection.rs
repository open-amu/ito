//! A format change is meaningful only across a verified handoff. It never
//! excuses a false driver label, a broken digest or a stale session.

use super::*;
use ito_ports::session::DriverSession;

#[test]
fn disagreeing_driver_and_capture_labels_cannot_report_completion_or_replace_a_valid_sample() {
    let trial = installed();
    let host = &trial.host;
    let wrong = Observer::mislabeled(&trial);
    let worker = host.checkpoints(&wrong);
    let error = WorkerError::IncompatibleCheckpoint(host.session);
    let running = trial.snapshot();
    assert_eq!(worker.completion(trial.binding), Err(error.clone()));
    assert_eq!(trial.snapshot(), running);
    pause(&trial);
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let paused = trial.snapshot();
    let totals = trial.db.totals();
    assert_eq!(worker.capture(trial.binding), Err(error.clone()));
    assert_eq!(host.store.checkpoint(host.history, &paused), Ok(None));
    assert_eq!(trial.snapshot(), paused);
    assert_eq!(trial.db.totals(), totals);

    let saved = host
        .checkpoints(&Observer::new(&trial))
        .capture(trial.binding)
        .expect("valid sample");
    let sealed = trial.snapshot();
    let totals = trial.db.totals();
    assert_eq!(worker.capture(trial.binding), Err(error));
    assert_eq!(wrong.calls(), 3);
    assert_eq!(trial.snapshot(), sealed);
    assert_eq!(
        host.store.checkpoint(host.history, &sealed),
        Ok(Some(saved))
    );
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_session_cannot_switch_formats_after_sealing_even_if_driver_and_sample_agree() {
    let trial = installed();
    let host = &trial.host;
    pause(&trial);
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let original = Observer::new(&trial);
    let saved = host
        .checkpoints(&original)
        .capture(trial.binding)
        .expect("sealed");
    let paused = trial.snapshot();
    let totals = trial.db.totals();
    let replacement = Observer::changed_format(&trial);
    assert_eq!(original.session(), replacement.session());
    assert_ne!(replacement.format(), saved.format());
    assert_eq!(
        host.checkpoints(&replacement).capture(trial.binding),
        Err(WorkerError::IncompatibleCheckpoint(host.session))
    );
    assert_eq!(replacement.calls(), 0);
    assert_eq!(trial.snapshot(), paused);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(
        host.store.checkpoint(host.history, &paused),
        Ok(Some(saved))
    );
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_new_format_cannot_turn_a_corrupted_checkpoint_into_a_restart_grant() {
    let (trial, saved) = restart::prepared();
    let host = &trial.host;
    let picker = Picker::replacement(&trial, saved.selection(), "test/2");
    let paused = trial.snapshot();
    let totals = trial.db.totals();
    let next = host
        .store
        .next_execution(host.history)
        .expect("available identity");
    assert_eq!(
        rusqlite::Connection::open(trial.db.path())
            .expect("fault injection")
            .execute("UPDATE checkpoints SET digest=zeroblob(32)", [])
            .expect("damage digest"),
        1
    );
    assert_eq!(
        host.checkpoints(&picker)
            .restart(paused.execution().task, picker.session(), &trial.root),
        Err(WorkerError::Storage(StoreFailure::Corrupt))
    );
    assert_eq!(picker.grants.get(), 0);
    assert!(picker.submitted.borrow().is_empty());
    assert_eq!(trial.snapshot(), paused);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(host.store.next_execution(host.history), Ok(next));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn an_old_label_on_the_final_capture_keeps_the_fence_until_a_matching_retry() {
    let (trial, saved) = restart::prepared();
    let host = &trial.host;
    let picker = Picker::replacement(&trial, saved.selection(), "test/2");
    let fresh = restart::handoff(&trial, &picker);
    let paused = trial.snapshot();
    let totals = trial.db.totals();
    let mut worker = host.checkpoints(&picker);
    for index in [1, 2, 6] {
        assert_eq!(worker.recheck(fresh, None), Ok(false));
        assert_eq!(picker.submitted.borrow().last(), Some(&index));
        assert_eq!(worker.recheck(fresh, None), Ok(false));
    }
    picker.mislabel_next_capture(saved.format());
    assert_eq!(
        worker.recheck(fresh, None),
        Err(WorkerError::IncompatibleCheckpoint(picker.session()))
    );
    assert_eq!(trial.snapshot(), paused);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(host.store.checkpoint(host.history, &paused), Ok(None));
    assert_eq!(
        host.store.candidates(host.history, &paused),
        Ok(saved.clone())
    );
    assert_eq!(
        worker.capture(fresh),
        Err(WorkerError::CheckpointRecheckRequired(fresh))
    );
    assert_eq!(worker.recheck(fresh, None), Ok(true));
    let sealed = host
        .store
        .checkpoint(host.history, &trial.snapshot())
        .expect("readback")
        .expect("sealed");
    assert_eq!(sealed.format(), picker.format());
    assert_eq!(sealed.binding(), fresh);
    assert_eq!(&*picker.submitted.borrow(), &[1, 2, 6]);
    assert_eq!(picker.grants.get(), 1);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}
