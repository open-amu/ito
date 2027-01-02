//! Recovery may inherit the earlier sealed files. The interrupted extension
//! supplies neither priority readback nor proof of possession.

use super::*;
use ito_ports::{
    checkpoint::MeterBaseline,
    control::{Report, SelectionControlStore},
};

fn late(host: &Host, binding: Binding) -> Report {
    let view = host
        .store
        .control_snapshot(host.history, binding)
        .expect("old inspection");
    let Some(Pending::Inspect { action, offset: 0 }) = view.pending else {
        panic!("missing selection action");
    };
    let ActionKind::Select(key) = action.kind else {
        panic!("missing priority change");
    };
    // An issued selection cannot claim another set of file handles. Replay
    // the actual vector checked in the writer just before the kill.
    assert!(matches!(
        host.store.selection_files(host.history, binding, key),
        Err(StoreFailure::StalePlan)
    ));
    Report {
        action,
        outcome: Outcome::Selected {
            enabled: vec![true, true, false],
        },
    }
}

fn install(trial: &Trial, old: Report) -> Selection {
    let binding = trial.binding;
    let host = &trial.host;
    assert_eq!(trial.drive(), Progress::Applied);
    let controls = host.controls(&trial.driver);
    assert_eq!(
        controls.drive_selection(binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    let before = trial.snapshot();
    let totals = trial.db.totals();
    let action = inheritance::pending(host, &before, binding);
    let retired = old.action.binding;
    assert_eq!(controls.observe(old), Ok(Progress::Idle));
    assert_eq!(trial.snapshot(), before);
    assert_eq!(inheritance::pending(host, &before, binding), action);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(trial.drive(), Progress::Applied);
    let choice = trial.choose(&[file(2)]);
    let paused = trial.snapshot();
    assert!(paused.rechecking());
    assert_eq!(paused.confirmed_selection(), Some(choice.key()));
    let source = host
        .store
        .candidates(host.history, &paused)
        .expect("old checkpoint");
    assert_eq!(source.binding(), retired);
    assert_eq!(source.selection(), &choice);
    assert_eq!(source.verified(), [true, true]);
    for index in 0..2 {
        assert_eq!(trial.driver.have(binding, index), Ok(false));
    }
    assert_eq!(read(trial, &choice), Err(StoreFailure::StalePlan));
    choice
}

pub(super) fn verify(crash: Crash) {
    let Crash {
        db,
        dir,
        host,
        client,
        root,
        proof,
        binding: old,
        fresh,
        driver,
        ..
    } = crash;
    let task_id = old.attempt.execution.task;
    let history = host.history;
    let before = host.snapshot(client.scope, task_id);
    assert_eq!(before.desired(), Desired::Run);
    let totals = db.totals();
    let response = late(&host, old);
    let worker = host.checkpoints(&driver);
    assert_eq!(
        worker.restart_after_exit(task_id, fresh, &root, &exit::Ordinary(&proof)),
        Err(StoreFailure::Unauthorized.into())
    );
    let group = host
        .store
        .manifest(history, task_id)
        .expect("original group");
    let held = root.drain(&group).expect("hold the base");
    let recover = || worker.restart_after_exit(task_id, fresh, &root, &proof);
    assert_eq!(recover(), Err(StoreFailure::Busy.into()));
    held.close();
    assert_eq!(host.snapshot(client.scope, task_id), before);
    assert_eq!(db.totals(), totals);
    assert_eq!(late(&host, old), response);

    let attempt = recover().expect("restart the last confirmed choice");
    drop(worker);
    let inherited = host.snapshot(client.scope, task_id);
    let binding = inherited.writers().bindings().next().expect("fresh writer");
    assert_ne!(binding.id, old.id);
    assert_eq!(binding.attempt, attempt);
    assert_eq!(inherited.execution().session, fresh);
    assert_eq!(inherited.execution().generation.get(), 2);
    assert_eq!(inherited.desired(), before.desired());
    assert_eq!(inherited.control_version(), before.control_version());
    assert!(inherited.rechecking());
    let current = db.totals();
    assert_eq!((current.claims, current.executions), (1, 2));
    assert_eq!(
        current.events - totals.events,
        inherited.revision().get() - before.revision().get()
    );
    assert_eq!(driver.pump(old), Err(DriverError::Unauthorized));
    let manifest = wait(|| {
        let state = driver.pump(binding).expect("initial disk check");
        assert_eq!(state.network_bytes, 0);
        (state.checked && state.idle).then_some(state.manifest)
    });
    let trial = Trial {
        driver,
        binding,
        manifest,
        host,
        client,
        root,
        dir,
        db,
    };
    let choice = install(&trial, response);
    let mut worker = trial.host.checkpoints(&trial.driver);
    wait(|| worker.recheck(binding, None).expect("rehash").then_some(()));
    drop(worker);
    let sealed = trial.snapshot();
    assert!(!sealed.rechecking());
    let saved = trial
        .host
        .store
        .checkpoint(history, &sealed)
        .expect("capture")
        .expect("sealed");
    assert_eq!(saved.serial().get(), 1);
    assert_eq!(saved.binding(), binding);
    assert_eq!(saved.selection(), &choice);
    assert_eq!(saved.verified(), [true, false]);
    assert!(matches!(saved.baseline(), MeterBaseline::Drained(_)));
    assert_eq!(trial.drive(), Progress::Applied);
    assert!(!trial.settle().paused);
    assert_eq!(read(&trial, &choice), Ok(pieces::first()));
    assert_eq!(trial.driver.have(binding, 1), Ok(false));

    let running = trial.snapshot();
    let resumed = trial
        .host
        .store
        .checkpoint(history, &running)
        .expect("resumed checkpoint")
        .expect("retained");
    assert_eq!(resumed.serial(), saved.serial());
    assert_eq!(resumed.selection(), saved.selection());
    assert_eq!(resumed.verified(), saved.verified());
    assert_eq!(
        resumed.baseline(),
        &MeterBaseline::Open(saved.stats().clone())
    );
    let totals = trial.db.totals();
    trial.driver.close().expect("successor");
    trial.root.close();
    trial.host.close();
    let reopened = trial.db.reopen();
    assert_eq!(reopened.snapshot(client.scope, task_id), running);
    assert_eq!(
        reopened.store.checkpoint(history, &running),
        Ok(Some(resumed))
    );
    assert_eq!(trial.db.totals(), totals);
    reopened.close();
}
