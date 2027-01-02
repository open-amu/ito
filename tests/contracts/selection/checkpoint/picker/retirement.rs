//! An interrupted scan can encounter bytes that were never downloaded.
//! Only enough missing bytes to disprove the last seal invalidate it.

use super::{History, Picker};
use crate::checkpoint::*;
use ito_domain::{Completion, SelectionProgress};
use ito_ports::{
    checkpoint::Checkpoint,
    shutdown::{ShutdownDriver, StoppedWriter},
};
use ito_runtime::{Checkpoints, Retirements};
use ito_sqlite::SqliteStore;

impl ShutdownDriver for Picker<'_> {
    fn pause_for_shutdown(&self, history: History, binding: Binding) -> Result<bool, StoreFailure> {
        self.check(history, binding, self.files);
        Ok(true)
    }

    fn close_writer(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<StoppedWriter, StoreFailure> {
        self.check(history, binding, self.files);
        self.trial.driver.retire();
        Ok(StoppedWriter { history, binding })
    }
}

fn interrupt(trial: &Trial, worker: Checkpoints<'_, SqliteStore, Picker<'_>>, keep: bool) {
    let before = trial.snapshot();
    assert!(before.rechecking());
    let progress = before.progress().expect("original seal");
    let totals = trial.db.totals();
    let old = before.execution();
    let session = Session {
        epoch: InstanceEpoch::new(old.session.epoch.get() + 1).expect("fresh session"),
        ..old.session
    };
    let successor = Retirements::from_checkpoints(worker)
        .retire(old.task, session, &trial.root)
        .expect("retire during recheck");
    let retired = trial.snapshot();
    assert_eq!(retired.execution(), successor);
    assert_eq!(retired.checkpoint_serial(), None);
    assert_eq!(retired.revision().get(), before.revision().get() + 1);
    assert_eq!(trial.db.totals().events, totals.events + 1);
    assert_eq!(retired.progress(), keep.then_some(progress));
}

// Preserve the incomplete 5/9 seal through an initial retirement. Without
// its bitmap the next writer must check all three selected pieces (4, 4, 1).
fn full_scan() -> (Trial, Checkpoint, Binding) {
    let (mut trial, saved) = restart::prepared();
    let picker = Picker::replacement(&trial, saved.selection(), "test/1");
    restart::handoff(&trial, &picker);
    interrupt(&trial, trial.host.checkpoints(&picker), true);
    let ready = trial.snapshot();
    assert!(ready.needs_full_recheck());
    let progress = SelectionProgress::new(Completion::Incomplete, 5, 9).expect("original seal");
    assert_eq!(ready.progress(), Some(progress));
    trial
        .host
        .service
        .submit(
            trial
                .client
                .resume(4, ready.execution().task, ready.control_version()),
        )
        .expect("resume for dispatch");
    let binding_id = BindingId::new(11).expect("replacement");
    trial.driver = Driver::with_writer(ready.execution().session, binding_id);
    let attempt = trial
        .host
        .delivery(&trial.driver)
        .dispatch_files(ready.execution().task, &trial.root)
        .expect("dispatch");
    let binding = Binding {
        attempt,
        id: binding_id,
    };
    let controls = trial.host.controls(&trial.driver);
    assert_eq!(controls.drive(binding), Ok(Progress::Applied));
    assert_eq!(
        controls.drive_selection(binding, &trial.root),
        Ok(Progress::Applied)
    );
    (trial, saved, binding)
}

fn settle(worker: &mut Checkpoints<'_, SqliteStore, Picker<'_>>, binding: Binding) {
    assert_eq!(worker.recheck(binding, None), Ok(false));
    assert_eq!(worker.recheck(binding, None), Ok(false));
}

#[test]
fn a_never_downloaded_piece_keeps_the_last_seal_on_an_interrupted_full_scan() {
    let (trial, saved, binding) = full_scan();
    let mut picker = Picker::replacement(&trial, saved.selection(), "test/1");
    picker.available[1] = false;
    let mut worker = trial.host.checkpoints(&picker);
    assert!(!saved.verified()[1]);
    settle(&mut worker, binding);
    assert_eq!(&*picker.submitted.borrow(), &[1]);
    interrupt(&trial, worker, true);
}

#[test]
fn missing_bytes_survive_an_intent_edit_that_drops_the_scan_cursor() {
    let (trial, saved, binding) = full_scan();
    let mut picker = Picker::replacement(&trial, saved.selection(), "test/1");
    picker.available[1] = false;
    let mut worker = trial.host.checkpoints(&picker);
    settle(&mut worker, binding);
    let task = trial.snapshot();
    trial
        .host
        .service
        .submit(
            trial
                .client
                .pause(5, task.execution().task, task.control_version()),
        )
        .expect("pause");
    assert_eq!(
        worker.recheck(binding, None),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
    settle(&mut worker, binding);
    assert_eq!(&*picker.submitted.borrow(), &[1, 2]);
    interrupt(&trial, worker, false);
}

#[test]
fn a_resumed_cursor_compares_misses_to_all_candidates_including_the_short_tail() {
    for tail in [false, true] {
        let (trial, saved, binding) = full_scan();
        let mut picker = Picker::replacement(&trial, saved.selection(), "test/1");
        picker.available[6] = false;
        settle(&mut trial.host.checkpoints(&picker), binding);
        let mut worker = trial.host.checkpoints(&picker);
        settle(&mut worker, binding);
        let report = worker.recheck_progress().expect("worker sample");
        assert_eq!((report.checked_bytes, report.wanted_bytes), (4, 5));
        if tail {
            settle(&mut worker, binding);
        }
        // Missing four bytes is consistent with a 5/9 seal. Missing
        // the one-byte tail too makes it impossible to retain five.
        interrupt(&trial, worker, !tail);
    }
}

#[test]
fn one_missing_saved_candidate_disproves_even_an_incomplete_seal() {
    let (trial, saved) = restart::prepared();
    let picker = Picker::replacement(&trial, saved.selection(), "test/1");
    let binding = restart::handoff(&trial, &picker);
    let mut worker = trial.host.checkpoints(&picker);
    settle(&mut worker, binding);
    assert_eq!(&*picker.submitted.borrow(), &[2]);
    assert!(saved.verified()[2]);
    interrupt(&trial, worker, false);
}

#[test]
fn a_single_missing_piece_disproves_a_complete_seal_even_during_a_full_scan() {
    let (mut trial, saved) = restart::prepared();
    let mut picker = Picker::replacement(&trial, saved.selection(), "test/2");
    picker.available[2] = true;
    let binding = restart::handoff(&trial, &picker);
    let mut worker = trial.host.checkpoints(&picker);
    for _ in 0..3 {
        settle(&mut worker, binding);
    }
    assert_eq!(worker.recheck(binding, None), Ok(true));
    drop(worker);
    let complete =
        SelectionProgress::new(Completion::WantedOnly, 9, 9).expect("all selected pieces");
    let before = trial.snapshot();
    assert_eq!(before.progress(), Some(complete));

    let old = before.execution().session;
    let session = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("fresh session"),
        ..old
    };
    trial.driver = Driver::with_writer(session, BindingId::new(11).expect("replacement"));
    let mut picker = Picker::replacement(&trial, saved.selection(), "test/3");
    picker.available[1] = false;
    let binding = restart::handoff(&trial, &picker);
    let mut worker = trial.host.checkpoints(&picker);
    settle(&mut worker, binding);
    assert_eq!(&*picker.submitted.borrow(), &[1]);
    interrupt(&trial, worker, false);
}
