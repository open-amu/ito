//! Interrupt between observation and commit without sleeping or creating
//! another writer. A stale answer must not survive a newer user command.

use super::*;
#[path = "checkpoint/blocked.rs"]
mod blocked;
#[path = "checkpoint/budget.rs"]
mod budget;
#[path = "checkpoint/completion.rs"]
mod completion;
#[path = "checkpoint/format.rs"]
mod format;
#[path = "checkpoint/metainfo.rs"]
mod metainfo;
#[path = "checkpoint/motion.rs"]
mod motion;
#[path = "checkpoint/observer.rs"]
mod observer;
#[path = "checkpoint/periodic.rs"]
mod periodic;
#[path = "checkpoint/picker.rs"]
mod picker;
#[path = "checkpoint/progress.rs"]
mod progress;
#[path = "checkpoint/restart.rs"]
mod restart;
#[path = "checkpoint/sharing.rs"]
mod sharing;
#[path = "checkpoint/shutdown.rs"]
mod shutdown;
use ito_domain::{DomainError, InstanceEpoch, InstanceId, Session};
use ito_engine::PlanError;
use ito_ports::{checkpoint::CheckpointStore, clock::MonotonicClock};
use ito_runtime::{WorkerError, scheduler::Capacity};
use observer::Observer;
use picker::Picker;
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

#[derive(Default)]
struct Clock(AtomicU64);

impl Clock {
    fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}

fn installed() -> Trial {
    let trial = Trial::new();
    verify_selection(
        &trial.host,
        &trial.root,
        &trial.driver,
        trial.request(2),
        trial.input(choice(&[file(7)])),
        Ok,
    );
    trial
}

fn pause(trial: &Trial) {
    let task = trial.snapshot();
    trial
        .host
        .service
        .submit(
            trial
                .client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
}

fn remove(trial: &Trial) {
    let task = trial.snapshot();
    trial
        .host
        .service
        .submit(
            trial
                .client
                .remove(4, task.execution().task, task.control_version()),
        )
        .expect("remove");
}

#[test]
fn a_changed_revision_discards_completion_and_an_interrupted_flush_cannot_seal_the_old_binding() {
    let trial = installed();
    let driver = Observer::new(&trial);
    let host = &trial.host;
    let worker = host.checkpoints(&driver);
    let before = trial.snapshot();
    driver.intercept(pause);
    assert_eq!(
        worker.completion(trial.binding),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(
        trial.snapshot().revision().get(),
        before.revision().get() + 1
    );
    assert!(matches!(
        worker.capture(trial.binding),
        Err(WorkerError::Planning(_))
    ));
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let paused = trial.snapshot();
    driver.intercept(remove);
    assert_eq!(
        worker.capture(trial.binding),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    let after = trial.snapshot();
    assert_eq!(after.revision().get(), paused.revision().get() + 1);
    assert_eq!(after.checkpoint_serial(), None);
    assert_eq!(driver.calls(), 2);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    let counts:(i64,i64,i64)=trial.db.reader().query_row(
        "SELECT (SELECT count(*) FROM checkpoints),(SELECT count(*) FROM events WHERE kind='checkpoint'),(SELECT count(*) FROM payload_claims)",[],
        |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).expect("no partial commits");
    assert_eq!(counts, (0, 0, 1));
}

#[test]
fn stale_foreign_or_missing_sessions_leave_the_same_claim_receipt_and_id_available() {
    let trial = installed();
    pause(&trial);
    let host = &trial.host;
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let source = Observer::new(&trial);
    let saved = host
        .checkpoints(&source)
        .capture(trial.binding)
        .expect("sealed");
    let task = trial.snapshot();
    let task_id = task.execution().task;
    let next = host.store.next_execution(host.history).expect("fresh id");
    let session = Session {
        epoch: InstanceEpoch::new(host.session.epoch.get() + 1).expect("next"),
        ..host.session
    };
    assert_eq!(
        host.checkpoints(&source)
            .restart(task_id, session, &trial.root),
        Err(WorkerError::DriverNotBuilt(session))
    );
    let foreign = Session {
        instance: InstanceId::new(host.session.instance.get() + 1).expect("another instance"),
        ..session
    };
    for wrong in [host.session, foreign] {
        let other = Observer::for_session(&trial, wrong);
        assert_eq!(
            host.checkpoints(&other)
                .restart(task_id, wrong, &trial.root),
            Err(WorkerError::Planning(PlanError::Domain(
                DomainError::StaleExecution
            )))
        );
        assert_eq!(other.calls(), 0);
    }
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(task, trial.snapshot());
    assert_eq!(host.store.next_execution(host.history), Ok(next));
    assert_eq!(host.store.checkpoint(host.history, &task), Ok(Some(saved)));
    assert_eq!(trial.counts(), (1, 1, 1, 1));
}

#[test]
fn a_surveyed_writer_can_seal_new_evidence_without_reusing_a_backup_as_restart_authority() {
    use ito_domain::{SharingGoal, SharingPolicy};
    use ito_ports::recovery::{LiveWriter, ProfileInventory, RecoveryStore};
    let mut t = installed();
    t.host
        .checkpoints(&Observer::new(&t))
        .configure_sharing(t.binding, SharingPolicy::Always(SharingGoal::CONTINUOUS))
        .expect("old policy");
    pause(&t);
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Applied)
    );
    let old = t
        .host
        .checkpoints(&Observer::new(&t))
        .capture(t.binding)
        .expect("before backup");
    let backup = Database::temporary();
    t.host.store.backup(&backup.path()).expect("online backup");
    t.host.close();
    t.host = backup.restore();
    t.client = t.host.client(1);
    let history = t.host.history;
    let driver = Observer::new(&t);
    let worker = t.host.checkpoints(&driver);
    assert_eq!(
        worker.capture(t.binding),
        Err(WorkerError::RecoveryRequired)
    );
    let watermark = t
        .host
        .store
        .recovery_watermark(history)
        .expect("barrier")
        .expect("closed");
    t.driver.fence();
    let output = t.snapshot().download().output;
    let survey = ProfileInventory {
        history,
        sessions: vec![t.host.session],
        writers: vec![LiveWriter {
            binding: t.binding,
            output,
            paused: false,
            payloads: t.driver.custody(),
        }],
    };
    assert_eq!(
        t.host.store.verify_inventory(history, watermark, survey),
        Ok(true)
    );
    let held = t.snapshot();
    assert!(worker.capture(t.binding).is_err());
    let task_id = held.execution().task;
    t.host
        .service
        .submit(t.client.resume(4, task_id, held.control_version()))
        .expect("resume intent");
    let controls = t.host.controls(&t.driver);
    assert_eq!(
        controls.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    t.host
        .service
        .submit(t.client.pause(5, task_id, t.snapshot().control_version()))
        .expect("new pause");
    assert_eq!(controls.drive(t.binding), Ok(Progress::Applied));
    assert_eq!(t.host.store.checkpoint(history, &t.snapshot()), Ok(None));
    assert_eq!(
        worker.sharing_policy(t.binding),
        Ok(SharingPolicy::Disabled)
    );
    let fresh = worker.capture(t.binding).expect("new flush");
    assert_eq!(fresh.serial().get(), old.serial().get() + 1);
    assert_eq!(
        fresh.stats().downloaded_bytes(),
        old.stats().downloaded_bytes()
    );
    assert!(fresh.stats().clock_rebased());
    assert!(!fresh.stats().is_complete());
    assert_eq!(fresh.stats().ratio(), None);
    assert_eq!(
        t.host.store.checkpoint(history, &t.snapshot()),
        Ok(Some(fresh.clone()))
    );
    assert_eq!(worker.capture(t.binding), Ok(fresh));
    assert_eq!(driver.calls(), 2);
}
