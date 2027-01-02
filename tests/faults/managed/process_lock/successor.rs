//! The successor never sees the old files. A busy drain and every missing
//! proof must leave the original claim in place until custody is exclusive.

use super::*;
use ito_contracts::Client;
use ito_domain::{ManifestId, Selection};
use ito_ports::{
    checkpoint::{
        Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan, SessionRegistration,
    },
    files::DrainLease,
    recovery::ProfileInventory,
    shutdown::{ShutdownProof, StoppedWriter},
    store::History,
};

#[test]
fn retirement_after_a_killed_first_create_never_repeats_the_create() {
    let db = Database::temporary();
    db.create().close();
    ito_contracts::create_private_directory(&db.path().with_extension("files")).expect("root");
    let retired = retire_after_kill(&db, "uncertain", None);
    verify_reopen(&db, retired);
}

#[test]
fn a_clean_handoff_covers_a_successor_killed_before_its_first_checkpoint() {
    for case in ["uncertain", "bound"] {
        let db = Database::temporary();
        db.create().close();
        ito_contracts::create_private_directory(&db.path().with_extension("files")).expect("root");
        let ready = retire_after_kill(&db, "uncertain", None);
        let retired = retire_after_kill(&db, case, Some(&ready));
        verify_reopen(&db, retired);
    }
}

fn verify_reopen(db: &Database, retired: Task) {
    let reopened = db.reopen();
    let client = reopened.client(1);
    assert_eq!(
        reopened.snapshot(client.scope, retired.execution().task),
        retired
    );
    reopened.close();
}

fn retire_after_kill(db: &Database, case: &str, ready: Option<&Task>) -> Task {
    use ito_runtime::{ElapsedClock, Retirements};
    let path = db.path();
    kill_owner(&path, case, || {
        matches!(ProcessLock::open(&path, None, Fixed), Err(StoreError::Busy))
    });
    let (store, lock) = crash::retry_busy(
        || ProcessLock::open(&path, None, Fixed),
        |error| matches!(error, StoreError::Busy),
    )
    .expect("reopen");
    let host = Host::from_store(store);
    let client = host.client(1);
    let task = host
        .service
        .receipt(client.scope, client.create(1, 2, 3).command.id())
        .expect("lookup")
        .expect("original receipt")
        .task;
    let before = host.snapshot(client.scope, task);
    let totals = db.totals();
    assert!(matches!(
        (case, before.creation()),
        ("uncertain", Creation::Uncertain(_)) | ("bound", Creation::Bound(..))
    ));
    assert!(before.checkpoint_serial().is_none());
    if let Some(ready) = ready {
        assert_eq!(before.execution(), ready.execution());
        assert_eq!(totals.executions, 2);
        assert_eq!(totals.claims, 1);
        assert_eq!(totals.receipts, 1);
        assert_eq!(
            lock.after_execution_exit(host.history, before.execution())
                .is_some(),
            crash::temp_exit_proof(),
            "{case}"
        );
    }
    let root = crash::register_after_kill(&path.with_extension("files"), host.history.profile);
    let old = before.execution().session;
    let session = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("fresh epoch"),
        ..old
    };
    lock.register(session).expect("reserve successor");
    let driver = Successor {
        history: host.history,
        download: before.download(),
        session,
    };
    let clock = ElapsedClock::default();
    let worker = Retirements::new(
        host.store.as_ref(),
        host.history,
        &driver,
        &host.scheduler,
        &clock,
    );
    let retire =
        |survey: &dyn RecoverySurvey| worker.retire_after_exit(task, session, &root, survey);
    let denied = Err(StoreFailure::Unauthorized.into());
    assert_eq!(retire(&Supervisor(host.history, session)), denied);
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(db.totals(), totals);
    let next = if crash::temp_exit_proof() {
        retire(&lock)
    } else {
        assert_eq!(retire(&lock), denied);
        retire(&Supervisor(host.history, old))
    }
    .expect("verified exit");
    let retired = host.snapshot(client.scope, task);
    assert_eq!(retired.creation(), Creation::Ready);
    assert_eq!(retired.execution(), next);
    assert_eq!(
        next.generation.get(),
        before.execution().generation.get() + 1
    );
    assert_eq!(next.session, session);
    assert_eq!(retired.checkpoint_serial(), None);
    assert_eq!(
        db.totals(),
        Totals {
            executions: totals.executions + 1,
            effects: totals.effects + 1,
            events: totals.events + 1,
            ..totals
        }
    );
    lock.retire(session).expect("return successor");
    assert_eq!(
        host.store
            .finish_shutdown(host.history, Duration::from_secs(10)),
        Ok(true)
    );
    lock.close().expect("clean shutdown");
    retired
}

#[test]
fn a_clean_reopen_in_the_same_process_cannot_attest_its_own_writer() {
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
    writer.close().expect("join");
    lock.retire(execution.session).expect("retire");
    let group = host
        .store
        .manifest(host.history, receipt.task)
        .expect("manifest");
    let drain = DrainLease::acquire(&root, group).expect("exclusive");
    let stopped = StoppedWriter {
        history: host.history,
        binding,
    };
    let proof = ShutdownProof::new(stopped, task.revision(), None, &drain).expect("proof");
    let finish = |store: &SqliteStore| {
        assert_eq!(
            store.finish_managed(
                host.history,
                std::slice::from_ref(&proof),
                Duration::from_secs(10)
            ),
            Ok(true)
        );
    };
    finish(&host.store);
    assert!(
        db.reader()
            .query_row("SELECT mark IS NULL FROM process_lock", [], |r| r
                .get::<_, bool>(0))
            .expect("coverage already ended before releasing the lock")
    );
    lock.close().expect("orderly release");
    let (next, guard) =
        ProcessLock::open(&db.path(), Some(host.history.profile), Fixed).expect("reopen");
    assert!(next.previously_clean());
    assert!(
        guard
            .after_execution_exit(host.history, execution)
            .is_none()
    );
    finish(&next);
    guard.close().expect("close");
}

struct Successor {
    history: History,
    download: Download,
    session: Session,
}

impl DriverSession for Successor {
    fn session(&self) -> Session {
        self.session
    }
}

impl SessionRegistration for Successor {
    fn registered_for(
        &self,
        history: History,
        download: Download,
        manifest: Option<ManifestId>,
    ) -> bool {
        self.history == history && self.download == download && manifest.is_none()
    }
}

impl CheckpointDriver for Successor {
    fn format(&self) -> &DriverFormat {
        panic!("no checkpoint on release")
    }

    fn capture(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: bool,
    ) -> Result<Capture, StoreFailure> {
        panic!("no driver call")
    }

    fn restart_cursor(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
    ) -> Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        panic!("no restart")
    }

    fn recheck(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        panic!("no restart")
    }
}

// Only the parent that reaped the fixture can use this independent
// evidence to clean up a task when the process lock refused to attest.
struct Supervisor(History, Session);

impl RecoverySurvey for Supervisor {
    fn survey(&self, _: History) -> Option<ProfileInventory> {
        None
    }

    fn after_exit(&self, history: History, session: Session) -> Option<ProfileInventory> {
        (self.0 == history && self.1 == session).then(|| ProfileInventory {
            history,
            sessions: vec![session],
            writers: Vec::new(),
        })
    }
}

pub(super) fn release(
    db: &Database,
    host: &Host,
    root: &Root,
    lock: &ProcessLock,
    removed: &Task,
    client: Client,
    attested: bool,
) {
    let task = removed.execution().task;
    let old = removed.execution().session;
    let successor = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("fresh session"),
        ..old
    };
    let driver = Successor {
        history: host.history,
        download: removed.download(),
        session: successor,
    };
    let checkpoints = host.checkpoints(&driver);
    let release =
        |survey: &dyn RecoverySurvey| checkpoints.release_after_exit(task, successor, root, survey);
    let refused = Err(StoreFailure::Unauthorized.into());
    assert_eq!(
        checkpoints.release_after_exit(task, old, root, lock),
        refused
    );
    let group = host.store.manifest(host.history, task).expect("retained");
    let totals = db.totals();
    let supervisor = Supervisor(host.history, old);
    // The driver identity survives an absent or returned reservation.
    // Even an independent exit survey cannot replace that reservation.
    for returned in [false, true] {
        if returned {
            lock.register(successor).expect("reserve successor");
            lock.retire(successor).expect("return unused reservation");
        }
        assert_eq!(release(&supervisor), refused);
        assert_eq!(host.snapshot(client.scope, task), *removed);
        assert_eq!(db.totals(), totals);
        assert!(host.store.manifest(host.history, task).as_ref() == Ok(&group));
    }
    lock.register(successor).expect("reserve successor");
    let held = crash::retry_busy(|| root.drain(&group), |error| *error == StoreFailure::Busy)
        .expect("independent drain");
    assert_eq!(
        release(lock),
        if attested { Ok(false) } else { refused.clone() }
    );
    held.close();
    assert_eq!(host.snapshot(client.scope, task), *removed);
    if attested {
        assert_eq!(release(lock), Ok(true));
    } else {
        assert_eq!(release(lock), refused);
        assert_eq!(host.snapshot(client.scope, task), *removed);
        assert!(host.store.manifest(host.history, task) == Ok(group));
        assert_eq!(release(&supervisor), Ok(true));
    }
    assert_eq!(release(lock), Ok(false));
    lock.retire(successor).expect("joined registration");
}
