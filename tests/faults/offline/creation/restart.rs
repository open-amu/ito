//! Only the original sealed selection may survive a lost replacement
//! binding. A new generation must verify those bytes independently.

use super::*;

#[test]
fn a_kill_during_the_replacement_create_can_rehash_the_original_checkpoint_after_exit() {
    let Lost {
        db,
        dir,
        root,
        host,
        client,
        proof,
        lost,
        driver,
    } = kill("restart");
    let task_id = lost.attempt.execution.task;
    let before = host.snapshot(client.scope, task_id);
    let totals = db.totals();
    assert_eq!((totals.claims, totals.executions), (1, 2));
    assert!(before.rechecking());
    assert_eq!(before.checkpoint_serial(), None);
    let fresh = driver.session();
    let worker = host.checkpoints(&driver);
    assert_eq!(
        worker.restart(task_id, fresh, &root),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(
        worker.restart_after_exit(task_id, fresh, &root, &exit::Ordinary(&proof)),
        Err(StoreFailure::Unauthorized.into())
    );
    let restart = || worker.restart_after_exit(task_id, fresh, &root, &proof);
    let group = host.store.manifest(host.history, task_id).expect("base");
    let held = root.drain(&group).expect("busy group");
    assert_eq!(restart(), Err(StoreFailure::Busy.into()));
    held.close();
    during_inventory(&host, lost, || {
        assert_eq!(restart(), Err(StoreFailure::StalePlan.into()));
    });
    assert_eq!(host.snapshot(client.scope, task_id), before);
    assert_eq!(db.totals(), totals);
    let attempt = restart().expect("inherit earlier checkpoint");
    drop(worker);
    let inherited = host.snapshot(client.scope, task_id);
    let binding = inherited.writers().bindings().next().expect("fresh writer");
    assert_eq!(binding.attempt, attempt);
    assert_eq!(attempt.execution.generation.get(), 3);
    assert_eq!(attempt.execution.session, fresh);
    assert_ne!(binding.id, lost.id);
    assert_eq!(inherited.control_version(), before.control_version());
    assert!(inherited.rechecking());
    assert_eq!(driver.pump(lost), Err(DriverError::Unauthorized));
    late_reply(&db, &host, &driver, lost);
    assert_eq!(host.snapshot(client.scope, task_id), inherited);
    assert_eq!(
        host.store
            .check_writers(host.history, &[(binding, group.root)]),
        Ok(())
    );
    let current = db.totals();
    assert_eq!((current.claims, current.executions), (1, 3));
    assert_eq!(
        current.events - totals.events,
        inherited.revision().get() - before.revision().get()
    );
    let saved = host
        .store
        .candidates(host.history, &inherited)
        .expect("original seal");
    assert_eq!(saved.binding().attempt.execution.generation.get(), 1);
    assert_eq!(saved.selection().files(), [file(1), file(2)]);
    assert_eq!(saved.selection().selection_version().get(), 2);
    assert_eq!(saved.verified(), [true, false]);
    let trial = Trial {
        driver,
        binding,
        manifest: saved.selection().manifest().clone(),
        host,
        client,
        root,
        dir,
        db,
    };
    trial.settle();
    assert_eq!(trial.drive(), Progress::Applied);
    assert_eq!(
        trial
            .host
            .controls(&trial.driver)
            .drive_selection(binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    let choice = trial.choose(&[file(1), file(2)]);
    assert_eq!(trial.driver.have(binding, 0), Ok(false));
    assert_eq!(read(&trial, &choice), Err(StoreFailure::StalePlan));
    let mut worker = trial.host.checkpoints(&trial.driver);
    wait(|| {
        worker
            .recheck(binding, None)
            .expect("recheck")
            .then_some(())
    });
    let checked = worker.capture(binding).expect("new seal");
    assert_eq!(checked.selection(), &choice);
    assert_eq!(checked.verified(), [true, false]);
    drop(worker);
    resume(&trial, 9);
    assert_eq!(read(&trial, &choice), Ok(pieces::first()));
    let running = trial.snapshot();
    let totals = trial.db.totals();
    trial.driver.close().expect("close");
    trial.root.close();
    trial.host.close();
    let reopened = trial.db.reopen();
    assert_eq!(reopened.snapshot(client.scope, task_id), running);
    assert_eq!(trial.db.totals(), totals);
    reopened.close();
}

#[test]
fn a_proven_exit_cannot_grant_the_same_layout_to_different_content() {
    let Lost {
        db,
        root,
        host,
        client,
        proof,
        lost,
        driver,
        dir,
    } = kill("restart");
    let task = lost.attempt.execution.task;
    let before = host.snapshot(client.scope, task);
    let totals = db.totals();
    let successor = Session {
        epoch: InstanceEpoch::new(driver.session().epoch.get() + 1).expect("later session"),
        ..driver.session()
    };
    driver.close().expect("release unused slot");
    let different: Libtorrent<WriteHandle> = wait(|| {
        match Libtorrent::new(
            successor,
            host.history,
            before.download(),
            ManifestId::new(71).expect("same layout"),
            pieces::different_content(),
            64,
        ) {
            Ok(driver) => Some(driver),
            Err(DriverError::Pending) => None,
            Err(error) => panic!("registration: {error:?}"),
        }
    });
    assert_eq!(
        host.checkpoints(&different)
            .restart_after_exit(task, successor, &root, &proof),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
    different.close().expect("no grant");
    root.close();
    host.close();
    let reopened = db.reopen();
    assert_eq!(reopened.snapshot(client.scope, task), before);
    assert_eq!(db.totals(), totals);
    reopened.close();
    dir.close().expect("retained files");
}
