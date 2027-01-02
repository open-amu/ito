//! An earlier removal and a consented deletion can have the same
//! request number, task, window, revision and control version.

use super::*;
use crate::Deletion;
use ito_domain::FileId;
use ito_ports::{
    acceptance::Remove,
    deletion::{
        DeletionId, DeletionKey, DeletionPhase, DeletionPlan, DeletionRecord, DeletionStore,
    },
    files::{DrainLease, FileIdentity, FileRoot, Manifest, Payload, SavedFile},
    store::History,
};

struct Lost(Arc<Store>);

impl AcceptanceStore for Lost {
    fn prepare(&self, _: Request) -> Result<Admission, StoreFailure> {
        panic!("ordinary admission cannot verify deletion")
    }
    fn commit(&self, _: Request, _: CommitPlan) -> Result<Receipt, StoreFailure> {
        panic!("ordinary removal cannot grant deletion")
    }
    fn receipt(&self, _: Scope, _: RequestId) -> Result<Option<Receipt>, StoreFailure> {
        Ok(Some(self.0.committed))
    }
    fn task(&self, _: Scope, _: TaskId) -> Result<Option<Task>, StoreFailure> {
        Ok(Some(self.0.task.clone()))
    }
}

impl DeletionStore for Lost {
    fn deletion_review(
        &self,
        _: Scope,
        _: TaskId,
    ) -> Result<(Task, FileIdentity, Vec<Payload>), StoreFailure> {
        panic!("must use the supplied review")
    }
    fn commit_deletion(
        &self,
        _: Request,
        _: CommitPlan,
        _: &[Payload],
    ) -> Result<Receipt, StoreFailure> {
        assert_eq!(self.0.commits.fetch_add(1, SeqCst), 0);
        Err(StoreFailure::OutcomeUnknown)
    }
    fn deletion_status(
        &self,
        _: Scope,
        _: TaskId,
    ) -> Result<Vec<(DeletionKey, DeletionPhase)>, StoreFailure> {
        panic!("status does not identify a request")
    }
    fn next_deletion(
        &self,
        _: History,
        _: Option<DeletionId>,
    ) -> Result<Option<(DeletionRecord, Manifest)>, StoreFailure> {
        panic!("no cleanup during acceptance")
    }
    fn commit_cleanup<F: FileRoot>(
        &self,
        _: History,
        _: DeletionPlan,
        _: &DrainLease<F>,
    ) -> Result<(), StoreFailure> {
        panic!("no cleanup during acceptance")
    }
}

#[test]
fn a_lost_deletion_reply_cannot_be_resolved_by_a_generic_receipt() {
    let (store, _) = setup();
    let lost = Lost(store);
    let prior = &lost.0.task;
    let request = Request {
        command: Command::Remove(Remove {
            request: lost.0.committed.request,
            task: prior.execution().task,
            expected: prior.control_version(),
        }),
        ..lost.0.request
    };
    let token = FileIdentity::new(2).expect("token");
    let mut file = Payload::new(FileId::new(1).expect("file"), token);
    file.saved = Some(SavedFile {
        parent: FileIdentity::new(3).expect("parent"),
        identity: token,
        path: "original".into(),
        inode: core::num::NonZeroU128::new(1),
    });
    let scheduler = Scheduler::new(Limits::default());
    let delete = Deletion::new(&lost, request.scope.history(), &scheduler);
    assert_eq!(
        delete.delete(request, prior, &[file]),
        Err(StoreFailure::OutcomeUnknown.into())
    );
    assert_eq!(lost.0.commits.load(SeqCst), 1);
    assert_eq!(scheduler.usage().expect("capacity").messages, 0);
}
