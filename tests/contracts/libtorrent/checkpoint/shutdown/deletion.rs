//! Losing a payload cannot certify the picker. The original writer
//! can still close after an audit or ticket refused the file.

use super::*;
use ito_ports::checkpoint::UnsealedWriter;

#[test]
fn lost_folder_after_the_final_capture_can_only_retire_without_a_seal() {
    lost_after_capture(|t| {
        let (payload, _) = paths(t);
        fs::rename(
            payload.parent().expect("folder"),
            t.dir.path().join("moved"),
        )
        .expect("move after capture");
    });
}

#[test]
fn lost_members_after_final_capture_can_only_retire_without_a_seal() {
    lost_after_capture(|t| {
        let (_, edge) = paths(t);
        fs::remove_file(edge).expect("unlink edge after capture");
    });
    lost_after_capture(|t| {
        let (payload, _) = paths(t);
        fs::remove_file(payload).expect("unlink payload after capture");
    });
}

fn lost_after_capture(displace: impl FnOnce(&Trial)) {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    pause(&t);
    capture(&t, &choice, true);
    displace(&t);
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    assert_foreign_rejected(&t);
    let proof = wait(
        || match UnsealedWriter::verify(&t.driver, t.host.history, t.binding) {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("joined original writer")),
        },
    );
    assert_eq!(proof.binding(), t.binding);
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    t.driver.close().expect("joined");
}

#[test]
fn lost_folder_still_fails_an_ordinary_join_without_explicit_retirement() {
    let t = Trial::new(pieces::metadata(), 64);
    let group = t
        .host
        .store
        .manifest(t.host.history, t.binding.attempt.execution.task)
        .expect("base");
    pause(&t);
    fs::remove_dir_all(t.dir.path().join(group.name())).expect("delete after pause");
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    assert_eq!(
        t.driver.close(),
        Err(DriverError::Storage(StoreFailure::Unauthorized))
    );
}

#[test]
fn lost_folder_without_a_selection_requires_verified_closure_before_replacement() {
    use ito_ports::files::PayloadRoot;
    use ito_runtime::{ElapsedClock, Retirements, WorkerError};

    let t = Trial::new(pieces::metadata(), 64);
    let original = t.snapshot();
    let owner = original.execution();
    let group = t
        .host
        .store
        .manifest(t.host.history, owner.task)
        .expect("base");
    let folder = t.dir.path().join(group.name());
    let reservation = t.root.guard_payloads(&group).expect("shared lease");
    fs::rename(&folder, t.dir.path().join("moved")).expect("move before first choice");
    let next = ito_domain::Session {
        epoch: InstanceEpoch::new(owner.session.epoch.get() + 1).expect("next"),
        ..owner.session
    };
    let clock = ElapsedClock::default();
    let mut worker = Retirements::new(
        &*t.host.store,
        t.host.history,
        &t.driver,
        &t.host.scheduler,
        &clock,
    );
    let busy = Err(WorkerError::Storage(StoreFailure::Busy));
    wait(|| {
        assert_eq!(worker.retire(owner.task, next, &t.root), busy);
        (t.driver.pause_for_shutdown(t.host.history, t.binding) == Err(StoreFailure::Unauthorized))
            .then_some(())
    });
    wait(|| {
        assert_eq!(worker.retire(owner.task, next, &t.root), busy);
        match UnsealedWriter::verify(&t.driver, t.host.history, t.binding) {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("writer joined before drain")),
        }
    });
    assert_eq!(worker.retire(owner.task, next, &t.root), busy);
    assert_eq!(t.snapshot(), original);
    reservation.close();
    let fresh = wait(|| match worker.retire(owner.task, next, &t.root) {
        Err(WorkerError::Storage(StoreFailure::Busy)) => None,
        result => Some(result.expect("retired")),
    });
    let retired = t.snapshot();
    assert_eq!(retired.execution(), fresh);
    assert_eq!(retired.desired(), original.desired());
    assert_eq!(retired.control_version(), original.control_version());
    assert!(retired.confirmed_selection().is_none());
    assert!(retired.checkpoint_serial().is_none());
    assert!(!folder.exists());
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    t.driver.close().expect("joined");
}

#[test]
fn only_an_actual_failed_file_audit_can_authorize_retirement_without_a_seal() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    let history = t.host.history;
    let binding = t.binding;
    let retire = || UnsealedWriter::verify(&t.driver, history, binding);
    assert_eq!(
        retire().expect_err("no audit failure"),
        StoreFailure::Unauthorized
    );
    pause(&t);
    let other = t.choose(&[file(1)]);
    assert_eq!(
        t.driver.capture(history, binding, &other, true),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        retire().expect_err("no audit failure"),
        StoreFailure::Unauthorized
    );
    let (payload, _) = paths(&t);
    fs::remove_file(&payload).expect("unlink open file");
    assert_eq!(
        t.driver.capture(history, binding, &choice, true),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        t.driver.close_writer(history, binding),
        Err(StoreFailure::Busy)
    );
    let proof = wait(|| match retire() {
        Err(StoreFailure::Busy) => None,
        result => Some(result.expect("retired")),
    });
    assert_eq!(proof.binding(), binding);
    assert_eq!(proof.history(), history);
    assert_eq!(retire().expect("same proof").binding(), binding);
    assert_eq!(
        t.driver.close_writer(history, binding),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(t.driver.pump(binding), Err(DriverError::Closed));
    t.driver.close().expect("joined");
}

#[test]
fn a_failed_write_to_a_deleted_file_stays_visible_until_unsealed_retirement() {
    failed_write(false);
}

#[test]
fn a_failed_write_to_a_moved_group_stays_visible_until_unsealed_retirement() {
    failed_write(true);
}

fn failed_write(move_group: bool) {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice);
    let history = t.host.history;
    let binding = t.binding;
    let (payload, _) = paths(&t);
    if move_group {
        fs::rename(payload.parent().expect("group"), t.dir.path().join("moved"))
            .expect("move before write");
    } else {
        fs::remove_file(payload).expect("unlink before write");
    }
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    let failed = wait(|| t.driver.pump(binding).err());
    assert_eq!(failed, DriverError::Storage(StoreFailure::Unauthorized));
    assert_eq!(t.driver.pump(binding), Err(failed));
    let pause = wait(|| match t.driver.pause_for_shutdown(history, binding) {
        Ok(false) => None,
        result => Some(result),
    });
    assert_eq!(pause, Err(StoreFailure::Unauthorized));
    let proof = wait(
        || match UnsealedWriter::verify(&t.driver, history, binding) {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("retired")),
        },
    );
    assert_eq!(proof.binding(), binding);
    assert_eq!(t.snapshot(), task);
    assert_eq!(
        t.driver.close_writer(history, binding),
        Err(StoreFailure::Unauthorized)
    );
    t.driver.close().expect("joined");
}

#[test]
fn a_disk_failure_before_native_pause_preserves_the_intent_without_a_false_ack() {
    use ito_runtime::{ElapsedClock, Retirements, WorkerError};

    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice);
    let original = task.execution();
    let (payload, _) = paths(&t);
    fs::remove_file(payload).expect("unlink before write");
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    let failed = wait(|| t.driver.pump(t.binding).err());
    assert_eq!(failed, DriverError::Storage(StoreFailure::Unauthorized));
    t.host
        .service
        .submit(t.client.pause(3, original.task, task.control_version()))
        .expect("intent");
    let paused = t.snapshot();
    let controls = t.host.controls(&t.driver);
    assert_eq!(controls.drive(t.binding), Ok(Progress::NotApplied));
    assert_eq!(t.snapshot(), paused);
    assert_eq!(paused.writers().binding_paused(t.binding), Some(false));
    let next = ito_domain::Session {
        epoch: InstanceEpoch::new(original.session.epoch.get() + 1).expect("next"),
        ..original.session
    };
    let clock = ElapsedClock::default();
    let mut worker = Retirements::new(
        &*t.host.store,
        t.host.history,
        &t.driver,
        &t.host.scheduler,
        &clock,
    );
    let fresh = wait(|| match worker.retire(original.task, next, &t.root) {
        Err(WorkerError::Storage(StoreFailure::Busy)) => None,
        result => Some(result.expect("retired")),
    });
    let retired = t.snapshot();
    assert_eq!(retired.execution(), fresh);
    assert_eq!(retired.desired(), ito_domain::Desired::Paused);
    assert_eq!(retired.control_version(), paused.control_version());
    assert!(retired.needs_full_recheck());
    assert!(retired.checkpoint_serial().is_none());
    t.driver.close().expect("joined");
}

#[test]
fn removal_after_a_denied_write_still_drains_the_exact_writer() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice);
    let task_id = task.execution().task;
    let (payload, _) = paths(&t);
    fs::remove_file(&payload).expect("unlink before write");
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    let failed = wait(|| t.driver.pump(t.binding).err());
    assert_eq!(failed, DriverError::Storage(StoreFailure::Unauthorized));
    t.host
        .service
        .submit(t.client.remove(3, task_id, task.control_version()))
        .expect("remove");
    assert_eq!(t.host.files(&t.root).release(task_id), Ok(false));
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(t.host.files(&t.root).release(task_id), Ok(true));
    assert!(t.snapshot().is_released());
    assert!(!payload.exists());
    t.driver.close().expect("joined");
}
