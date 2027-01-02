//! A confirmed diagnostic has no direct effect on the binding. Exercise
//! the independent successor, exclusive drain and actual release transaction.

use super::*;
use ito_domain::{Download, ManifestId, RequestId, Task};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Command, Remove, Request},
    checkpoint::{SessionExit, SessionExitStore, SessionRegistration},
    files::{
        DrainLease, FileIdentity, FileKind, FileRoot, FileStore, Manifest, ReadHandle, Target,
    },
    session::DriverSession,
    store::{Claim, CommitPlan, History, ProfileId, StoreFailure},
};
use std::{num::NonZeroU32, result::Result as StdResult};

struct Successor(History, Download, Session);

impl DriverSession for Successor {
    fn session(&self) -> Session {
        self.2
    }
}

impl SessionRegistration for Successor {
    fn registered_for(
        &self,
        history: History,
        download: Download,
        manifest: Option<ManifestId>,
    ) -> bool {
        (history, download, manifest) == (self.0, self.1, None)
    }
}

// bound_task assigns synthetic tokens to a single boundary file. Hold
// a real file lock through the transaction, including on Windows.
struct Group<'a>(ProfileId, &'a Path);

impl FileRoot for Group<'_> {
    type WriteHandle = ();
    type Reader = Self;
    type Drain = File;

    fn profile(&self) -> ProfileId {
        self.0
    }
    fn identity(&self) -> StdResult<FileIdentity, StoreFailure> {
        Ok(FileIdentity::new(4).expect("root"))
    }
    fn drain(&self, manifest: &Manifest) -> StdResult<File, StoreFailure> {
        assert_eq!(manifest.root, self.identity()?);
        assert_eq!(manifest.container.get(), 5);
        let [file] = &manifest.artifacts[..] else {
            panic!("expected the original group");
        };
        assert_eq!(file.target.path, "boundary");
        assert_eq!(file.target.kind, FileKind::Boundary);
        assert_eq!(file.identity.get(), 6);
        let handle = File::open(self.1).expect("original boundary");
        match handle.try_lock() {
            Ok(()) => Ok(handle),
            Err(TryLockError::WouldBlock) => Err(StoreFailure::Busy),
            Err(error) => panic!("unexpected lock failure {error}"),
        }
    }
    fn check_targets(&self, _: &[Target]) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
    fn prepare(&self, _: &[Target]) -> StdResult<Manifest, StoreFailure> {
        unreachable!()
    }
    fn write_handle(&self, _: &Manifest) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
    fn reader(&self, _: &Manifest, _: usize) -> StdResult<Self, StoreFailure> {
        unreachable!()
    }
}

impl ReadHandle for Group<'_> {
    fn close(self) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
}

fn check(store: &SqliteStore, expected: &Task) -> Result<()> {
    let execution = expected.execution();
    let released = expected.is_released();
    store.read(|db| {
        let actual = crate::projection::task(db, execution.task)?.expect("tombstone");
        assert_eq!(actual, *expected);
        let output = expected.download().output;
        let claim = if released { Claim::Free(output) } else { Claim::held_by(expected) };
        assert_eq!(crate::projection::claim(db, output)?, claim);
        // Removal records a stop obligation. A release by independent exit
        // must never invent a stop attempt or a successful answer.
        let mut query = db.prepare(
            "SELECT 1 FROM outbox o JOIN bindings b USING(execution_id,binding_id)
             JOIN outbox s USING(execution_id,binding_id)
             WHERE o.execution_id=?1 AND o.kind='create' AND o.state='confirmed' AND o.result='applied'
               AND s.kind='stop' AND s.state='ready' AND s.last_attempt IS NULL AND s.result IS NULL
               AND (SELECT count(*) FROM outbox)=2 AND (SELECT count(*) FROM attempts)=1
               AND (SELECT count(*) FROM receipts)=2 AND b.active!=?2
               AND (SELECT count(*) FROM claims)=1-?2 AND (SELECT count(*) FROM file_claims)=1-?2
               AND (SELECT count(*) FROM file_claims WHERE execution_id=o.execution_id
                    AND file_token=X'00000000000000000000000000000006')=1-?2
               AND (SELECT count(*) FROM events)=4+?2
               AND (SELECT count(*) FROM events WHERE kind='released')=?2
               AND (SELECT count(*) FROM session_exits WHERE purpose='release'
                   AND execution_id=o.execution_id AND binding_id=b.binding_id AND successor_epoch=9)=?2",
        )?;
        assert!(query.exists(rusqlite::params![execution.id.get(), released])?);
        Ok(())
    })
}

#[test]
fn only_a_confirmed_exit_with_exclusive_custody_can_release_the_removed_binding() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("review.db");
    let boundary = dir.path().join("boundary");
    std::fs::write(&boundary, b"retained")?;
    killed(&path, "", || Ok(()))?;
    let (store, lock) = uncertain(&path)?;
    let history = store.history();
    let group = Group(history.profile, &boundary);
    let user = PrincipalId::new(1).expect("principal");
    let scope = store.authorize(user)?;
    let id = original_task(&store)?;
    let before = store.exit_review(scope, id)?.expect("pending review");
    let remove = Remove {
        task: id,
        request: RequestId::new(11).expect("remove"),
        expected: store
            .task(scope, id)
            .expect("read")
            .expect("bound")
            .control_version(),
    };
    let request = Request {
        scope,
        window: store.issue_window(scope, NonZeroU32::MIN)?,
        command: Command::Remove(remove),
    };
    let Admission::Remove(Some(bound)) = store.prepare(request.clone()).expect("authorized") else {
        panic!("expected removal");
    };
    let plan = CommitPlan::remove(&bound, remove).expect("remove");
    let task = plan.next().clone();
    store.commit(request, plan).expect("held after removal");
    assert!(!store.verify_exit(scope, before)?);
    let question = store.exit_review(scope, id)?.expect("removed");
    let mut session = task.execution().session;
    session.epoch = InstanceEpoch::new(session.epoch.get() + 1).expect("next");
    let driver = Successor(history, task.download(), session);
    lock.register(session)?;
    let verify = || SessionExit::verify(history, &task, session, &driver, &lock);
    assert!(matches!(verify(), Err(StoreFailure::Unauthorized)));
    check(&store, &task)?;
    assert!(store.verify_exit(scope, question)?);
    let pin = || DrainLease::acquire(&group, store.manifest(history, id).expect("held group"));
    let other = File::open(&boundary)?;
    other.lock_shared()?;
    assert!(verify().is_ok());
    assert!(matches!(pin(), Err(StoreFailure::Busy)));
    check(&store, &task)?;
    drop(other);
    let (exit, registered) = verify().expect("independent exit");
    let plan = CommitPlan::release_after_exit(&task, &exit).expect("release");
    let lease = pin().expect("exclusive");
    exit.check_registration(registered)
        .expect("still registered");
    let released = plan.next().clone();
    assert_eq!(
        store.release_after_exit(history, plan, exit, &lease),
        Ok(true)
    );
    drop(lease);
    assert!(released.is_released());
    assert_eq!(released.revision().get(), task.revision().get() + 1);
    assert!(!store.verify_exit(scope, question)?);
    check(&store, &released)?;
    lock.retire(session)?;
    crate::process_lock::tests::finish(&store);
    lock.close()?;
    for _ in 0..2 {
        let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
        check(&store, &released)?;
        assert_eq!(count(&store)?, 1);
        let current = store.authorize(user)?;
        let diagnostic = store
            .exit_review(current, id)?
            .expect("retained diagnostic");
        assert_eq!(diagnostic.verified_at, Some(1_800_000_000));
        assert_eq!(diagnostic.revision, question.revision);
        assert_eq!(diagnostic.execution, question.execution);
        assert!(!store.verify_exit(current, question)?);
        assert_eq!(std::fs::read(&boundary)?, b"retained");
        store.close()?;
        lock.cancel_startup()?;
    }
    Ok(())
}
