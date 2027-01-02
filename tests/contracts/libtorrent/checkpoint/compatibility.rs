//! A managed writer hashes the full choice even with an unchanged format.
//! A matching layout alone cannot authorize a different content identity.

use super::{
    CheckpointDriver, Progress, Selection, Trial, capture, file, formats, paths, pieces,
    reselection, resume, wait,
};
use ito_domain::InstanceEpoch;
use ito_engine::checkpoint::{plan_checkpoint, sample};
use ito_ports::checkpoint::{Checkpoint, CheckpointStore, DriverFormat};
use std::fs;

#[test]
fn all_torrent_layouts_use_the_same_piece_format_for_live_and_flushed_observations() {
    let check = |trial: Trial, selected| {
        let choice = trial.choose(&[selected]);
        trial.accept(2, choice.clone());
        let expected = DriverFormat::new("libtorrent-pieces/1").expect("piece format");
        assert_eq!(trial.driver.format(), &expected);
        assert_eq!(capture(&trial, &choice, false).format, expected);
        reselection::pause(&trial, 3);
        let saved = trial
            .host
            .checkpoints(&trial.driver)
            .capture(trial.binding)
            .expect("flushed observation");
        assert_eq!(saved.format(), &expected);
        trial.driver.close().expect("close");
    };
    check(Trial::new(pieces::metadata(), 64), file(2));
    check(formats::trial(formats::Format::V2), file(1));
    check(formats::trial(formats::Format::Hybrid), file(1));
}

// Model a previous implementation through the public commit path. Keep the
// real pinned bytes, counters, selection and digest intact.
fn seal(trial: &Trial, choice: &Selection, format: DriverFormat) -> Checkpoint {
    let mut actual = capture(trial, choice, true);
    actual.format = format.clone();
    save(
        &trial.host,
        &trial.snapshot(),
        trial.binding,
        choice,
        actual,
    );
    let saved = trial
        .host
        .store
        .checkpoint(trial.host.history, &trial.snapshot())
        .expect("read")
        .expect("present");
    assert_eq!(saved.format(), &format);
    saved
}

pub(super) fn save(
    host: &ito_contracts::Host,
    task: &ito_domain::Task,
    binding: ito_domain::Binding,
    choice: &Selection,
    actual: ito_ports::checkpoint::Capture,
) {
    let stats = sample(binding, actual.downloaded_bytes, 1, None).expect("counters");
    let plan = plan_checkpoint(
        task,
        choice.clone(),
        actual,
        ito_ports::checkpoint::MeterBaseline::Drained(stats),
        None,
    )
    .expect("first plan")
    .expect("new checkpoint");
    host.store
        .save_checkpoint(host.history, plan)
        .expect("write");
}

// Reacquire the same group with a new native session and a different alert
// budget. Neither change alters how candidate bits address whole pieces.
fn restart(trial: Trial, choice: &Selection) -> (Trial, Checkpoint) {
    let (trial, session) = replacement(trial, choice);
    handoff(trial, choice, session)
}

fn replacement(mut trial: Trial, choice: &Selection) -> (Trial, ito_domain::Session) {
    let before = trial.snapshot();
    let old = trial.binding;
    let original = trial.driver.format().clone();
    let host = &trial.host;
    let session = ito_domain::Session {
        epoch: InstanceEpoch::new(old.attempt.execution.session.epoch.get() + 1)
            .expect("successor"),
        ..old.attempt.execution.session
    };
    trial.driver.close().expect("retire previous writer");
    trial.driver = wait(|| {
        match ito_libtorrent::Libtorrent::new(
            session,
            host.history,
            before.download(),
            choice.manifest_id(),
            pieces::metadata(),
            128,
        ) {
            Ok(driver) => Some(driver),
            Err(ito_libtorrent::DriverError::Pending) => None,
            Err(error) => panic!("register successor: {error:?}"),
        }
    });
    assert_eq!(trial.driver.format(), &original);
    (trial, session)
}

fn start_scan(mut trial: Trial, session: ito_domain::Session) -> Trial {
    let before = trial.snapshot();
    let old = trial.binding;
    let host = &trial.host;
    let attempt = host
        .checkpoints(&trial.driver)
        .restart(before.execution().task, session, &trial.root)
        .expect("restart");
    trial.binding = trial
        .snapshot()
        .writers()
        .bindings()
        .next()
        .expect("fresh binding");
    assert_eq!(trial.binding.attempt, attempt);
    assert_ne!(trial.binding.id, old.id);
    trial.settle();
    assert_eq!(trial.drive(), Progress::Applied);
    assert_eq!(
        host.controls(&trial.driver)
            .drive_selection(trial.binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    for index in 0..2 {
        assert_eq!(trial.driver.have(trial.binding, index), Ok(false));
    }
    trial
}

pub(super) fn handoff(
    trial: Trial,
    choice: &Selection,
    session: ito_domain::Session,
) -> (Trial, Checkpoint) {
    let before = trial.snapshot();
    let trial = start_scan(trial, session);
    let mut worker = trial.host.checkpoints(&trial.driver);
    wait(|| {
        worker
            .recheck(trial.binding, None)
            .expect("rehash")
            .then_some(())
    });
    let sealed = trial.snapshot();
    assert!(!sealed.rechecking());
    assert_eq!(sealed.control_version(), before.control_version());
    let observed = trial.settle();
    assert!(observed.paused && !observed.transferring);
    assert_eq!(observed.network_bytes, 0);
    let saved = worker.capture(trial.binding).expect("replay");
    assert_eq!(trial.snapshot(), sealed);
    assert_eq!(saved.format(), trial.driver.format());
    assert_eq!(saved.binding(), trial.binding);
    assert_eq!(saved.selection(), choice);
    assert_eq!(saved.serial().get(), 1);
    drop(worker);
    (trial, saved)
}

#[test]
fn retirement_during_native_recheck_drains_the_writer_without_sealing_a_partial_scan() {
    use ito_ports::store::StoreFailure;
    use ito_runtime::{ElapsedClock, Retirements, WorkerError};

    let trial = Trial::new(pieces::metadata(), 64);
    let choice = trial.choose(&[file(2)]);
    let task = trial.accept(2, choice.clone());
    trial
        .driver
        .submit_piece(&task, 0, pieces::first())
        .expect("boundary");
    trial.settle();
    reselection::pause(&trial, 3);
    seal(
        &trial,
        &choice,
        DriverFormat::new("fixture/other").expect("force full scan"),
    );
    let (trial, session) = replacement(trial, &choice);
    let trial = start_scan(trial, session);
    let host = &trial.host;
    let prior = trial.snapshot();
    assert!(prior.rechecking());
    // Yield immediately after submission, before the next poll can consume it.
    assert_eq!(
        trial
            .driver
            .recheck(host.history, trial.binding, &choice, &super::scan(0)),
        Ok(super::pending(0))
    );
    assert_eq!(
        trial
            .driver
            .restart_cursor(host.history, trial.binding, &choice)
            .map(|position| (position.start, position.pending)),
        Ok((0, Some(0)))
    );
    assert_eq!(trial.snapshot(), prior);
    let mut shutdown = host
        .managed_shutdown(&trial.driver, &trial.root, &[trial.binding])
        .expect("owner");
    assert_eq!(
        shutdown.close(std::time::Duration::from_secs(1)),
        Err(WorkerError::CheckpointRecheckRequired(trial.binding))
    );
    drop(shutdown);
    let next = ito_domain::Session {
        epoch: InstanceEpoch::new(session.epoch.get() + 1).expect("next"),
        ..session
    };
    let clock = ElapsedClock::default();
    let mut worker = Retirements::new(
        &*host.store,
        host.history,
        &trial.driver,
        &host.scheduler,
        &clock,
    );
    let fresh = wait(
        || match worker.retire(prior.execution().task, next, &trial.root) {
            Err(WorkerError::Storage(StoreFailure::Busy)) => None,
            result => Some(result.expect("retire with no exit survey")),
        },
    );
    let ready = trial.snapshot();
    assert_eq!(ready.execution(), fresh);
    assert_eq!(ready.control_version(), prior.control_version());
    assert_eq!(ready.revision().get(), prior.revision().get() + 1);
    assert_eq!(ready.checkpoint_serial(), None);
    assert!(ready.needs_full_recheck());
    assert_eq!(ready.writers().bindings().count(), 0);
    assert!(!ready.is_released());
    trial.driver.close().expect("closed");
}

#[test]
fn managed_restarts_recover_post_seal_writes_and_reject_damage_with_either_format() {
    for compatible in [true, false] {
        let trial = Trial::new(pieces::metadata(), 64);
        let choice = trial.choose(&[file(2)]);
        let task = trial.accept(2, choice.clone());
        trial
            .driver
            .submit_piece(&task, 0, pieces::first())
            .expect("first boundary");
        trial.settle();
        reselection::pause(&trial, 3);
        let format = if compatible {
            trial.driver.format().clone()
        } else {
            DriverFormat::new("libtorrent/2.0.16/abi8").expect("legacy label")
        };
        let previous = seal(&trial, &choice, format);
        assert_eq!(previous.verified(), [true, false]);
        resume(&trial, 4);
        trial
            .driver
            .submit_piece(&trial.snapshot(), 1, b"aaatail".to_vec())
            .expect("unrecorded tail");
        trial.settle();
        reselection::pause(&trial, 5);
        let (_, edge) = paths(&trial);
        let mut bytes = fs::read(&edge).expect("boundaries");
        bytes[0] ^= 1;
        fs::write(edge, bytes).expect("corrupt only the first boundary");
        let (trial, next) = restart(trial, &choice);
        assert_eq!(next.verified(), [false, true]);
        assert_eq!(trial.driver.have(trial.binding, 0), Ok(false));
        assert_eq!(trial.driver.have(trial.binding, 1), Ok(true));
        trial.driver.close().expect("close");
    }
}

#[test]
fn a_foreign_empty_picker_rechecks_the_selected_boundary_and_skips_unrelated_pieces() {
    let trial = Trial::new(pieces::metadata(), 64);
    let choice = trial.choose(&[file(1)]);
    trial.accept(2, choice.clone());
    reselection::pause(&trial, 3);
    let foreign = DriverFormat::new("fixture/other").expect("foreign format");
    let saved = seal(&trial, &choice, foreign);
    assert_eq!(saved.verified(), [false, false]);
    resume(&trial, 4);
    trial
        .driver
        .submit_piece(&trial.snapshot(), 0, pieces::first())
        .expect("later bytes");
    trial.settle();
    reselection::pause(&trial, 5);
    let (trial, next) = restart(trial, &choice);
    assert_eq!(next.verified(), [true, false]);
    assert_eq!(
        trial
            .driver
            .restart_cursor(trial.host.history, trial.binding, &choice),
        Ok(1.into())
    );
    trial.driver.close().expect("close");
}

#[test]
fn a_successor_with_the_same_layout_but_different_piece_hashes_gets_no_writer() {
    let trial = Trial::new(pieces::metadata(), 64);
    let choice = trial.choose(&[file(2)]);
    trial.accept(2, choice.clone());
    reselection::pause(&trial, 3);
    let saved = seal(&trial, &choice, trial.driver.format().clone());
    let before = trial.snapshot();
    let totals = trial.db.totals();
    let old = before.execution().session;
    let session = ito_domain::Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("successor"),
        ..old
    };
    trial.driver.close().expect("retire original writer");
    let changed = pieces::different_content();
    let replacement: ito_libtorrent::Libtorrent<ito_fs::WriteHandle> = wait(|| {
        match ito_libtorrent::Libtorrent::new(
            session,
            trial.host.history,
            before.download(),
            choice.manifest_id(),
            changed.clone(),
            64,
        ) {
            Ok(driver) => Some(driver),
            Err(ito_libtorrent::DriverError::Pending) => None,
            Err(error) => panic!("register successor: {error:?}"),
        }
    });
    let task = before.execution().task;
    assert_eq!(
        trial
            .host
            .checkpoints(&replacement)
            .restart(task, session, &trial.root),
        Err(ito_runtime::WorkerError::Storage(
            ito_ports::store::StoreFailure::Unauthorized
        ))
    );
    assert_eq!(trial.host.snapshot(trial.client.scope, task), before);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(
        trial.host.store.checkpoint(trial.host.history, &before),
        Ok(Some(saved))
    );
    replacement.close().expect("unused registration");
}
