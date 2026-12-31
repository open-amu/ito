//! Kill a completed task's new owner after dispatch but before priority
//! readback. The initial seal remains valid for the inherited selection.

use super::*;
use ito_domain::Completion;
use ito_runtime::{Retirements, WorkerError};

const TEST: &str = "profile::faults::steps::inheritance::killing_the_new_writer_before_selection_readback_keeps_the_original_seal";

pub(super) fn retire(
    host: &Host,
    root: &Root,
    lock: &ProcessLock,
    creator: Client,
    driver: ito_libtorrent::Libtorrent<ito_fs::WriteHandle>,
    selected: Receipt,
) -> Task {
    let task = selected.task;
    let snapshot = || host.snapshot(creator.scope, task);
    let sealed = snapshot();
    let next = ito_runtime::registration_session(host.history, &sealed, None).expect("successor");
    let mut retire = Retirements::from_checkpoints(host.checkpoints(&driver));
    crate::wait(|| match retire.retire(task, next, root) {
        Err(WorkerError::Storage(StoreFailure::Busy)) => None,
        result => Some(result.expect("retire sealed writer")),
    });
    drop(retire);
    driver.close().expect("release original writer");
    lock.retire(sealed.execution().session)
        .expect("release reservation");
    let ready = snapshot();
    assert_eq!(ready.execution().session, next);
    assert_eq!(ready.progress(), sealed.progress());
    ready
}

pub(super) fn dispatch(
    host: &Host,
    root: &Root,
    lock: &ProcessLock,
    creator: Client,
    ready: Task,
    selected: Receipt,
) -> ! {
    let task = selected.task;
    let next = ready.execution().session;
    lock.register(next).expect("register successor");
    let replacement = crate::register(host, &ready, &pieces::metadata(), 64);
    crate::dispatch(host, &replacement, root, creator, task);
    let pending = host.snapshot(creator.scope, task);
    assert!(pending.rechecking());
    assert_eq!(pending.confirmed_selection(), None);
    assert_eq!(pending.progress(), ready.progress());
    owner::hold(selected, pending)
}

#[test]
fn killing_the_new_writer_before_selection_readback_keeps_the_original_seal() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        commit(Path::new(&database), Path::new(&root), Step::Inherited);
    }
    if !crash::temp_exit_proof() {
        return;
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let barrier = owner::kill(&db.path(), root.path(), TEST, 0);
    let task = barrier.task;
    assert_eq!(active_execution(&db.path(), task), barrier.writer);
    assert_eq!(db.totals().executions, 2);
    let mut parked = None;
    for _ in 0..2 {
        let host = reopen(&db.path(), root.path());
        let app = client(&host);
        verify_receipt(&db, &app, &barrier);
        eventually(|| {
            let view = app.task_view(task).expect("inherited view");
            assert_eq!(view.record.completion(), Some(Completion::AllVerified));
            let exact = ito_profile::VerifiedBytes {
                bytes: 16_391,
                wanted: 16_391,
            };
            assert_eq!(view.status.verified, Some(exact));
            assert_eq!(view.record.progress.map(Into::into), Some(exact));
            view.record.creation == CreationStage::Ready && view.status.activity == Activity::Idle
        });
        let view = subscription::single(&app, task);
        assert_eq!(view.status.activity, Activity::Idle);
        let row = &view.record;
        assert_eq!(row.completion(), Some(Completion::AllVerified));
        assert_eq!(view.status.verified, row.progress.map(Into::into));
        let entries = app.files(task).expect("inherited choice");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].verified_bytes, Some(16_384));
        assert!(entries[1].selected);
        assert!(!entries[0].selected && !entries[2].selected);
        assert!(matches!(row.selection, Some(SelectionStatus::Pending(_))));
        assert_eq!(*parked.get_or_insert(row.revision), row.revision);
        assert_eq!(
            host.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        let totals = db.totals();
        assert_eq!(
            (totals.executions, totals.operations, totals.claims),
            (3, 2, 1)
        );
    }
}
