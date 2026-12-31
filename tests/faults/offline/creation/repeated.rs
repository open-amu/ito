//! Each lost create needs an exit proof for its own session. Neither an
//! earlier proof nor an earlier attempt can retire the latest one.

use super::*;
use ito_domain::{NonExecution, NonExecutionProof};
use ito_engine::checkpoint::plan_restart_after_exit;
use ito_ports::checkpoint::{SessionExit, SessionExitStore};

struct Twice {
    crash: Lost,
    task: Task,
    /// The exit of the first replacement, already consumed by the second.
    older: exit::Exit,
}

/// Commit the restart grant and stop before its create can be recorded.
fn grant(crash: &Lost, task: &Task) {
    let Lost {
        root,
        host,
        proof,
        driver,
        ..
    } = crash;
    let (history, store) = (host.history, &host.store);
    let (exit, _) =
        SessionExit::verify(history, task, driver.session(), driver, proof).expect("exit");
    let (_, base, files) = store.exit_group(history, task, &exit).expect("group");
    let saved = store
        .exit_checkpoint(history, task, &exit)
        .expect("checkpoint")
        .expect("sealed");
    let fresh = store.next_execution(history).expect("new execution");
    let plan = plan_restart_after_exit(task, Claim::held_by(task), &saved, fresh, &exit)
        .expect("restart plan");
    let lease = WriteLease::acquire(root, base.clone()).expect("base");
    let pins = PayloadLease::acquire(root, base, files).expect("payloads");
    store
        .restart_after_exit(history, plan, exit, &lease, &pins, driver.content_id())
        .expect("grant");
}

fn lose_twice() -> Twice {
    let crash = kill("restart");
    let id = crash.lost.attempt.execution.task;
    let first = crash.host.snapshot(crash.client.scope, id);
    grant(&crash, &first);
    let Lost {
        db,
        dir,
        root,
        host,
        proof: older,
        lost,
        driver,
        ..
    } = crash;
    let second = driver.session();
    driver.close().expect("close");
    host.close();
    let host = db.reopen();
    let client = host.client(1);
    let task = host.snapshot(client.scope, id);
    assert_eq!(task.execution().generation.get(), 3);
    assert!(matches!(task.creation(), Creation::Uncertain(_)));
    let totals = db.totals();
    assert_eq!((totals.claims, totals.executions), (1, 3));
    let proof = exit::Exit::reaped(host.history, second);
    let layout = ManifestId::new(71).expect("layout");
    let (_, driver) = inheritance::successor(&host, &task, layout, &pieces::metadata());
    let crash = Lost {
        db,
        dir,
        root,
        host,
        client,
        proof,
        lost,
        driver,
    };
    Twice { crash, task, older }
}

/// The witnesses of both exits must survive a reopen and a backup.
fn survives(crash: Lost, claims: u64, executions: u64) {
    let Lost {
        db,
        dir,
        root,
        host,
        client,
        lost,
        driver,
        ..
    } = crash;
    let id = lost.attempt.execution.task;
    let after = host.snapshot(client.scope, id);
    let backup = Database::temporary();
    host.store.backup(&backup.path()).expect("backup");
    driver.close().expect("close");
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, id), after);
    let totals = db.totals();
    assert_eq!((totals.claims, totals.executions), (claims, executions));
    if !after.is_released() {
        let saved = host.store.candidates(host.history, &after).expect("seal");
        assert_eq!(saved.binding().attempt.execution.generation.get(), 1);
        assert_eq!(saved.verified(), [true, false]);
    }
    host.close();
    let restored = backup.restore();
    let epoch = restored.history.epoch;
    let client = restored.client(1);
    let held = restored.snapshot(client.scope, id);
    assert_eq!(held.is_released(), after.is_released());
    assert_eq!(held.is_frozen(), !after.is_released());
    restored.close();
    let restored = backup.reopen_at(epoch);
    assert_eq!(restored.snapshot(client.scope, id), held);
    restored.close();
    root.close();
    dir.close().expect("files");
}

#[test]
fn two_replacements_lost_in_a_row_restart_from_the_original_checkpoint() {
    let Twice { crash, task, older } = lose_twice();
    let id = task.execution().task;
    let fresh = crash.driver.session();
    let worker = crash.host.checkpoints(&crash.driver);
    assert_eq!(
        worker.restart_after_exit(id, fresh, &crash.root, &older),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(crash.host.snapshot(crash.client.scope, id), task);
    let attempt = worker
        .restart_after_exit(id, fresh, &crash.root, &crash.proof)
        .expect("restart again");
    assert_eq!(attempt.execution.generation.get(), 4);
    drop(worker);
    survives(crash, 1, 4);
}

#[test]
fn two_replacements_lost_in_a_row_release_only_after_the_latest_exit() {
    let Twice { crash, task, older } = lose_twice();
    let id = task.execution().task;
    let host = &crash.host;
    let fresh = crash.driver.session();
    host.service
        .submit(crash.client.remove(7, id, task.control_version()))
        .expect("remove");
    let removed = host.snapshot(crash.client.scope, id);
    let worker = host.checkpoints(&crash.driver);
    let release = |proof| worker.release_after_exit(id, fresh, &crash.root, proof);
    assert_eq!(release(&older), Err(StoreFailure::Unauthorized.into()));
    assert_eq!(host.snapshot(crash.client.scope, id), removed);
    assert_eq!(release(&crash.proof), Ok(true));
    assert_eq!(release(&crash.proof), Ok(false));
    assert_eq!(host.store.check_writers(host.history, &[]), Ok(()));
    drop(worker);
    survives(crash, 0, 3);
}

#[test]
fn a_second_lost_attempt_releases_after_the_first_was_proved_absent() {
    let Lost {
        db,
        dir,
        root,
        host,
        client,
        proof,
        lost,
        driver,
    } = kill("create");
    let id = lost.attempt.execution.task;
    let history = host.history;
    let task = host.snapshot(client.scope, id);
    let ready = host.observe(
        &task,
        CreateEvidence::NotApplied(NonExecution {
            attempt: lost.attempt,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    let second = CreateAttempt {
        number: Attempt::new(2).expect("second attempt"),
        ..lost.attempt
    };
    let plan = plan_dispatch(&ready, second, Claim::held_by(&ready), None).expect("dispatch");
    let group = host.store.manifest(history, id).expect("base");
    let lease = WriteLease::acquire(&root, group).expect("lease");
    host.store
        .dispatch_files(history, plan, &lease, driver.content_id())
        .expect("grant");
    drop(lease);
    driver.close().expect("close");
    host.close();
    let host = db.reopen();
    let client = host.client(1);
    let task = host.snapshot(client.scope, id);
    assert_eq!(task.creation(), Creation::Uncertain(second.number));
    let layout = ManifestId::new(71).expect("layout");
    let (fresh, driver) = inheritance::successor(&host, &task, layout, &pieces::metadata());
    host.service
        .submit(client.remove(7, id, task.control_version()))
        .expect("remove");
    let worker = host.checkpoints(&driver);
    assert_eq!(
        worker.release_after_exit(id, fresh, &root, &proof),
        Ok(true)
    );
    drop(worker);
    let after = host.snapshot(client.scope, id);
    assert!(after.is_released());
    assert_eq!(host.delivery(&driver).pending(id), Ok(vec![]));
    // The reply contradicts the proof that retired the first attempt.
    assert_eq!(
        host.delivery(&driver).observe(CreateEvidence::Bound(lost)),
        Err(WorkerError::UnmatchedEvidence)
    );
    assert_eq!(host.snapshot(client.scope, id), after);
    assert_eq!(host.store.check_writers(host.history, &[]), Ok(()));
    assert_eq!(db.totals().claims, 0);
    driver.close().expect("close");
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, id), after);
    host.close();
    root.close();
    dir.close().expect("files");
}
