//! Kill a live profile at each accepted intent and on either side of
//! selection readback. Only the replacement process may prove the exit.

#[path = "profile/legacy.rs"]
mod legacy;
#[path = "profile/owner.rs"]
mod owner;
#[path = "profile/saved.rs"]
mod saved;
#[path = "profile/steps.rs"]
mod steps;
#[path = "profile/subscription.rs"]
mod subscription;

use super::*;
use ito_contracts::{Database, crash, managed::active_execution};
use ito_domain::{Creation, Task, TaskId};
use ito_ports::{acceptance::WindowId, store::StoreFailure};
use ito_profile::{ProfileError, ProfileRequest, Receipt};
use ito_sqlite::ProcessLock;
use std::{env, num::NonZeroU64, path::Path};

const DATABASE: &str = "ITO_PROFILE_CRASH_DATABASE";
const ROOT: &str = "ITO_PROFILE_CRASH_ROOT";
const CASE: &str = "ITO_PROFILE_CRASH_CUT";
const TEST: &str =
    "profile::faults::a_kill_after_each_commit_preserves_the_last_intent_and_receipt";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cut {
    Created,
    Queued,
    QueuedThenRemove,
    Selected,
    Confirmed,
    Sealed,
    Pause,
    Paused,
    Reselected,
    Resume,
    Remove,
}

struct Barrier {
    task: TaskId,
    serial: NonZeroU64,
    control: u64,
    sequence: u64,
    writer: u64,
}

#[test]
fn a_kill_after_each_commit_preserves_the_last_intent_and_receipt() {
    use Cut::*;
    let mut cuts = vec![Created, Queued, QueuedThenRemove, Reselected];
    if crash::temp_exit_proof() {
        cuts.extend([Selected, Confirmed, Sealed, Pause, Paused, Resume, Remove]);
    }
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("private root");
        let number = env::var(CASE)
            .expect("cut")
            .parse::<usize>()
            .expect("index");
        owner::commit(Path::new(&database), Path::new(&root), cuts[number]);
    }
    for (number, cut) in cuts.into_iter().enumerate() {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("private root");
        let barrier = owner::kill(&db.path(), root.path(), TEST, number);
        verify_recovery(&db, &root, cut, &barrier);
    }
}

fn verify_recovery(db: &Database, root: &ManagedDir, cut: Cut, barrier: &Barrier) {
    let before = db.totals();
    assert_eq!(before.tasks, 1);
    assert_eq!(before.operations, before.receipts);
    assert_eq!(before.receipts, barrier.control);
    let profile = reopen(&db.path(), root.path());
    let first = client(&profile);
    let receipt = verify_receipt(&first, barrier);
    // The same key must settle across an edit reservation in one host call.
    assert_eq!(owner::replay(&first, cut, receipt), Ok(receipt));
    assert_eq!(db.totals().operations, before.operations);
    stabilize(db, &first, cut, receipt, barrier);
    let settled = first
        .task_view(receipt.task)
        .expect("original intent")
        .record;
    assert_eq!(settled.control_version, receipt.control_version);
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    let profile = reopen(&db.path(), root.path());
    let client = client(&profile);
    assert_eq!(verify_receipt(&client, barrier), receipt);
    stabilize(db, &client, cut, receipt, barrier);
    let again = client.task_view(receipt.task).expect("same intent").record;
    assert_eq!(again.desired, settled.desired);
    assert_eq!(again.control_version, settled.control_version);
    assert_eq!(again.latest_selection, settled.latest_selection);
    assert_eq!(again.released, settled.released);
    assert_eq!(db.totals().operations, before.operations);
    assert_eq!(db.totals().claims, u64::from(!settled.released));
    continue_after_recovery(db, &client, cut, receipt, barrier);
    assert_eq!(
        db.totals().claims,
        u64::from(!matches!(cut, Cut::Remove | Cut::QueuedThenRemove))
    );
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean),
        "{cut:?}"
    );
}

fn reopen(database: &Path, root: &Path) -> ManagedProfile {
    ManagedProfile::open(ProfileOptions::new(database, root)).expect("exclusive handoff after kill")
}

fn verify_receipt(client: &ProfileClient, barrier: &Barrier) -> Receipt {
    let key = ProfileRequest::from_window(WindowId {
        history: client.scope().history(),
        serial: barrier.serial,
    })
    .expect("saved window");
    let receipt = client
        .receipt(key)
        .expect("renewed grant")
        .expect("accepted");
    assert_eq!(receipt.request, key.request_id());
    assert_eq!(receipt.task, barrier.task);
    assert_eq!(receipt.control_version.get(), barrier.control);
    assert_eq!(receipt.sequence.get(), barrier.sequence);
    let task = client.task_view(receipt.task).expect("snapshot").record;
    assert_eq!(task.control_version, receipt.control_version);
    assert!(task.revision.get() >= receipt.revision.get());
    receipt
}

// A clean close retires a live writer. On the next open the execution
// may be different but the intent, claim and original receipt must agree.
fn stabilize(db: &Database, client: &ProfileClient, cut: Cut, receipt: Receipt, barrier: &Barrier) {
    eventually(|| {
        let view = client.task_view(receipt.task).expect("original task");
        let task = &view.record;
        assert_eq!(task.control_version, receipt.control_version);
        match cut {
            Cut::Created => {
                task.creation == CreationStage::Ready
                    && view.status.activity == Activity::Blocked(TaskBlocker::Selection)
            }
            Cut::Queued | Cut::QueuedThenRemove | Cut::Pause | Cut::Paused | Cut::Reselected => {
                task.creation == CreationStage::Ready
                    && task.desired == Desired::Paused
                    && task.latest_selection.is_some()
                    && matches!(task.selection, Some(SelectionStatus::Pending(_)))
                    && view.status.activity == Activity::Idle
            }
            Cut::Remove => task.released && task.desired == Desired::Removed,
            Cut::Selected | Cut::Confirmed | Cut::Sealed | Cut::Resume => {
                running(&view)
                    && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
                    && active_execution(&db.path(), receipt.task) != barrier.writer
            }
        }
    });
}

fn continue_after_recovery(
    db: &Database,
    client: &ProfileClient,
    cut: Cut,
    receipt: Receipt,
    barrier: &Barrier,
) {
    let task_id = receipt.task;
    let next = match cut {
        Cut::Created => client
            .select(
                request(client),
                task_id,
                receipt.control_version,
                &[file(2)],
            )
            .expect("choose"),
        Cut::Queued | Cut::Pause | Cut::Paused | Cut::Reselected => client
            .resume(request(client), task_id, receipt.control_version)
            .expect("resume"),
        Cut::QueuedThenRemove => {
            let removed = client
                .remove(request(client), task_id, receipt.control_version)
                .expect("remove before readback");
            return stabilize(db, client, Cut::Remove, removed, barrier);
        }
        Cut::Remove | Cut::Selected | Cut::Confirmed | Cut::Sealed | Cut::Resume => return,
    };
    stabilize(db, client, Cut::Resume, next, barrier);
    if cut == Cut::Reselected {
        client
            .open_reader(task_id, file(1), Duration::from_secs(10))
            .expect("new selection")
            .cancel();
        assert!(
            client
                .open_reader(task_id, file(2), Duration::from_secs(10))
                .is_err()
        );
    }
}
