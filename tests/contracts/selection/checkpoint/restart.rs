//! A restart must retire the original writer before the replacement can
//! acquire the same files and confirm inherited priorities under pause.

use super::*;
use ito_ports::{checkpoint::Checkpoint, session::DriverSession};

fn selected() -> Selection {
    let manifest_id = ManifestId::new(71).expect("manifest");
    let payload = |n, bytes| LayoutEntry::Payload {
        file_id: file(n),
        bytes,
    };
    let manifest = FileManifest::new(
        manifest_id,
        4,
        &[
            payload(5, 6), // unselected prefix into piece 1
            payload(7, 3), // pieces 1 and 2
            payload(6, 1), // shares piece 2
            payload(8, 2),
            LayoutEntry::Padding { bytes: 4 },
            payload(9, 4),
            payload(10, 0), // an empty member grants no piece
            payload(11, 4),
            payload(2, 1), // short final piece 6
        ],
    )
    .expect("layout");
    Selection::new(
        &manifest,
        manifest_id,
        &[file(7), file(6), file(10), file(2)],
    )
    .expect("selected files")
}

pub(super) fn prepared() -> (Trial, Checkpoint) {
    let mut trial = Trial::new();
    let files = selected();
    verify_selection(
        &trial.host,
        &trial.root,
        &trial.driver,
        trial.request(2),
        trial.input(files.clone()),
        Ok,
    );
    pause(&trial);
    let host = &trial.host;
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let old = Picker::source(&trial, &files);
    let saved = host
        .checkpoints(&old)
        .capture(trial.binding)
        .expect("prior sample");
    assert_eq!(saved.stats().downloaded_bytes(), 5);
    let session = Session {
        epoch: InstanceEpoch::new(host.session.epoch.get() + 1).expect("new session"),
        ..host.session
    };
    trial.driver = Driver::with_writer(session, BindingId::new(10).expect("replacement writer"));
    (trial, saved)
}

pub(super) fn handoff(trial: &Trial, picker: &Picker<'_>) -> Binding {
    let host = &trial.host;
    let before = trial.snapshot();
    let session = picker.session();
    let task = before.execution().task;
    let attempt = host
        .checkpoints(picker)
        .restart(task, session, &trial.root)
        .expect("new writer");
    let fresh = trial.snapshot().writers().bindings().next().expect("bound");
    assert_eq!(fresh.attempt, attempt);
    assert_ne!(fresh.id, trial.binding.id);
    assert_eq!(attempt.execution.session, picker.session());
    assert_eq!(trial.snapshot().control_version(), before.control_version());
    assert_eq!(picker.grants.get(), 1);
    let controls = host.controls(&trial.driver);
    assert_eq!(controls.drive(fresh), Ok(Progress::Applied));
    assert_eq!(
        controls.drive_selection(fresh, &trial.root),
        Ok(Progress::Applied)
    );
    fresh
}

#[test]
fn a_refused_restart_rechecks_the_new_choice_even_outside_the_saved_candidates() {
    let (trial, saved) = prepared();
    let host = &trial.host;
    let task = trial.snapshot().execution().task;
    let initial = Picker::replacement(&trial, saved.selection(), "test/1");
    host.checkpoints(&initial)
        .restart(task, initial.session(), &trial.root)
        .expect("restart");
    let fresh = trial.snapshot().writers().bindings().next().expect("bound");
    let controls = host.controls(&trial.driver);
    assert_eq!(controls.drive(fresh), Ok(Progress::Applied));
    trial.driver.response.replace(Some(Outcome::NotApplied));
    assert_eq!(
        controls.drive_selection(fresh, &trial.root),
        Ok(Progress::NotApplied)
    );
    let rejected = trial.snapshot();
    assert_eq!(rejected.selection(), None);
    let selected = Selection::after_rejection(
        saved.selection().manifest(),
        rejected.latest_selection().expect("refused choice"),
        &[file(11)],
    )
    .expect("new choice");
    host.files(&trial.root)
        .select(
            trial.request(4),
            SelectionInput::new(fresh, selected.clone()).expect("input"),
        )
        .expect("accept");
    assert_eq!(
        controls.drive_selection(fresh, &trial.root),
        Ok(Progress::Applied)
    );
    let confirmed = trial.snapshot();
    let picker = Picker::replacement(&trial, &selected, "test/1");
    let mut worker = host.checkpoints(&picker);
    assert_eq!(
        worker.capture(fresh),
        Err(WorkerError::CheckpointRecheckRequired(fresh))
    );
    assert_eq!(worker.recheck(fresh, None), Ok(false));
    assert_eq!(worker.recheck(fresh, None), Ok(false));
    assert_eq!(trial.snapshot(), confirmed);
    assert_eq!(&*picker.submitted.borrow(), &[5]);
    assert_eq!(worker.recheck(fresh, None), Ok(true));
    let sealed = host
        .store
        .checkpoint(host.history, &trial.snapshot())
        .expect("sample")
        .expect("sealed");
    assert_eq!(sealed.selection(), &selected);
    assert_eq!(
        sealed.stats().downloaded_bytes(),
        saved.stats().downloaded_bytes()
    );
    assert!(sealed.verified()[5]);
    assert!(!saved.verified()[5]);
}

#[test]
fn a_proven_absent_grant_retries_locally_or_transfers_to_a_new_session() {
    use ito_domain::{Creation, NonExecution, NonExecutionProof};
    use ito_ports::delivery::CreateEvidence;

    for replace_session in [false, true] {
        let (mut trial, saved) = prepared();
        let task_id = trial.snapshot().execution().task;
        let second = trial.driver.session();
        let third = Session {
            epoch: InstanceEpoch::new(second.epoch.get() + 1).expect("next epoch"),
            ..second
        };
        let driver = Picker::replacement(&trial, saved.selection(), "test/1");
        driver.lose_reply.set(true);
        let attempt = trial
            .host
            .checkpoints(&driver)
            .restart(task_id, second, &trial.root)
            .expect("lost reply");
        let uncertain = trial.snapshot();
        assert_eq!(uncertain.creation(), Creation::Uncertain(attempt.number));
        for session in [second, third] {
            let probe = Observer::for_session(&trial, session);
            assert_eq!(
                trial
                    .host
                    .checkpoints(&probe)
                    .restart(task_id, session, &trial.root),
                Err(WorkerError::Storage(StoreFailure::StalePlan))
            );
            assert_eq!(trial.snapshot(), uncertain);
            assert_eq!(probe.calls(), 0);
        }
        let ready = trial.host.observe(
            &uncertain,
            CreateEvidence::NotApplied(NonExecution {
                attempt,
                proof: NonExecutionProof::CompleteInventory,
            }),
        );
        assert_eq!(ready.creation(), Creation::Ready);
        assert!(ready.rechecking());
        trial.host.close();
        trial.host = trial.db.reopen();
        assert_eq!(trial.snapshot(), ready);
        if replace_session {
            trial.driver = Driver::with_writer(third, BindingId::new(11).expect("next writer"));
        }
        let driver = Picker::replacement(&trial, saved.selection(), "test/1");
        let binding = handoff(&trial, &driver);
        let delivered = binding.attempt;
        if replace_session {
            assert_eq!(delivered.execution.generation.get(), 3);
            assert_ne!(delivered.execution.id, attempt.execution.id);
            assert_eq!(delivered.number.get(), 1);
        } else {
            assert_eq!(delivered.execution, attempt.execution);
            assert_eq!(delivered.number.get(), 2);
        }
        let host = &trial.host;
        assert_eq!(
            host.store.candidates(host.history, &trial.snapshot()),
            Ok(saved.clone())
        );
        let mut worker = host.checkpoints(&driver);
        for _ in 0..8 {
            if worker.recheck(binding, None).expect("drive recheck") {
                break;
            }
        }
        assert!(!trial.snapshot().rechecking());
        drop(worker);
        trial.host.close();
        trial.host = trial.db.reopen();
        assert_eq!(trial.snapshot().execution(), delivered.execution);
    }
}
