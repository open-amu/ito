//! A clean handoff cannot establish when a legacy writer exited or turn
//! this process's own joined writer into an exit witness.

use super::*;

#[test]
fn a_clean_handoff_cannot_extend_coverage_to_an_older_ready_execution() {
    let db = Database::temporary();
    let path = db.path();
    let files = path.with_extension("files");
    ito_contracts::create_private_directory(&files).expect("root");
    let host = db.create();
    let history = host.history;
    let root = Root::register(&files, history.profile).expect("root");
    let client = host.client(1);
    let receipt = host
        .files(&root)
        .create(client.create(1, 2, 3), &managed::targets())
        .expect("claim");
    let execution = host.snapshot(client.scope, receipt.task).execution();
    root.close();
    host.close();

    // The first lifetime lock starts after the pre-existing execution.
    let (store, lock) = ProcessLock::open(&path, Some(history.profile), Fixed).expect("open");
    assert_eq!(
        store.finish_shutdown(history, Duration::from_secs(10)),
        Ok(true)
    );
    lock.close().expect("clean handoff");
    kill_owner(&path, "uncertain", || {
        matches!(ProcessLock::open(&path, None, Fixed), Err(StoreError::Busy))
    });
    let (store, lock) = crash::retry_busy(
        || ProcessLock::open(&path, Some(history.profile), Fixed),
        |error| matches!(error, StoreError::Busy),
    )
    .expect("reopen after kill");
    let host = Host::from_store(store);
    let client = host.client(1);
    let task = host.snapshot(client.scope, receipt.task);
    assert_eq!(task.execution(), execution);
    assert!(matches!(task.creation(), Creation::Uncertain(_)));
    assert!(lock.after_execution_exit(history, execution).is_none());
    assert_eq!(db.totals().claims, 1);
    host.service
        .submit(client.remove(2, receipt.task, task.control_version()))
        .expect("remove");
    let removed = host.snapshot(client.scope, receipt.task);
    let root = crash::register_after_kill(&files, history.profile);
    successor::release(&db, &host, &root, &lock, &removed, client, false);
    assert_eq!(db.totals().claims, 0);
    assert_eq!(
        host.store.finish_shutdown(history, Duration::from_secs(10)),
        Ok(true)
    );
    lock.close().expect("returned");
    let reopened = db.reopen();
    assert!(reopened.snapshot(client.scope, receipt.task).is_released());
    reopened.close();
}

#[test]
fn a_clean_reopen_excludes_a_drained_writer_with_an_unreleased_claim() {
    let db = Database::temporary();
    let (store, lock) = ProcessLock::create(&db.path(), Fixed).expect("create");
    let host = Host::from_store(store);
    let client = host.client(1);
    let (_directory, root) = ito_contracts::managed_root(host.history.profile);
    let receipt = host
        .files(&root)
        .create(client.create(1, 2, 3), &managed::targets())
        .expect("claim");
    let execution = host.snapshot(client.scope, receipt.task).execution();
    lock.register(execution.session).expect("registered");
    let (writer, binding) = managed::bind(&host, client, &root, receipt);
    let task = host.snapshot(client.scope, receipt.task);
    host.service
        .submit(client.remove(2, receipt.task, task.control_version()))
        .expect("remove");
    let removed = host.snapshot(client.scope, receipt.task);
    let stop = Proposal::for_binding(&removed, binding).expect("stop");
    let action = host.store.begin_control(host.history, stop).expect("issue");
    writer.close().expect("join");
    let child = Child {
        lifetime: BindingId::new(91).expect("child"),
        native: NonZeroU64::new(91).expect("native"),
        stopped: true,
        closed: true,
        detached: true,
    };
    let report = Report {
        action,
        outcome: Outcome::stopping(vec![child]),
    };
    assert_eq!(
        host.store.record_control(host.history, report),
        Ok(Progress::Drained)
    );
    lock.retire(execution.session).expect("joined");
    let totals = db.totals();
    assert_eq!(totals.claims, 1);
    assert_eq!(
        host.store
            .finish_shutdown(host.history, Duration::from_secs(10)),
        Ok(true)
    );
    lock.close().expect("clean shutdown");
    let (store, guard) =
        ProcessLock::open(&db.path(), Some(host.history.profile), Fixed).expect("reopen");
    let reopened = Host::from_store(store);
    let client = reopened.client(1);
    assert!(
        guard
            .after_execution_exit(host.history, execution)
            .is_none()
    );
    assert_eq!(reopened.snapshot(client.scope, receipt.task), removed);
    assert_eq!(db.totals(), totals);
    assert_eq!(reopened.files(&root).release(receipt.task), Ok(true));
    assert_eq!(db.totals().claims, 0);
    assert_eq!(
        reopened
            .store
            .finish_shutdown(reopened.history, Duration::from_secs(10)),
        Ok(true)
    );
    guard.close().expect("close");
}
