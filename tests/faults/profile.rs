//! Kill a live profile at each accepted intent and on either side of
//! selection readback. Only the replacement process may prove the exit.

#[path = "profile/legacy.rs"]
mod legacy;
#[path = "profile/owner.rs"]
mod owner;
#[path = "profile/steps.rs"]
mod steps;

use super::*;
use ito_contracts::{Database, crash};
use ito_domain::TaskId;
use ito_ports::{acceptance::WindowId, store::StoreFailure};
use ito_profile::{ProfileError, ProfileRequest, Receipt, TaskBlocker};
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

fn running(task: &Task) -> bool {
    task.desired() == Desired::Run
        && task.confirmed_selection().is_some()
        && task.confirmed_selection() == task.latest_selection()
        && task.checkpoint_serial().is_some()
        && !task.rechecking()
        && task
            .writers()
            .bindings()
            .any(|binding| task.writers().binding_paused(binding) == Some(false))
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
    let mut profile = reopen(&db.path(), root.path());
    let first = client(&profile);
    let receipt = verify_receipt(&first, barrier);
    // A replacement can be holding the task's short edit exclusion.
    // Retain the identical window while it transfers custody.
    eventually(|| match owner::replay(&first, cut, receipt) {
        Err(ProfileError::Storage(StoreFailure::Busy)) => false,
        other => {
            assert_eq!(other, Ok(receipt));
            true
        }
    });
    assert_eq!(db.totals().operations, before.operations);
    stabilize(&first, cut, receipt, barrier);
    let settled = first.task(receipt.task).expect("original intent");
    assert_eq!(settled.control_version(), receipt.control_version);
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    let mut profile = reopen(&db.path(), root.path());
    let client = client(&profile);
    assert_eq!(verify_receipt(&client, barrier), receipt);
    stabilize(&client, cut, receipt, barrier);
    let again = client.task(receipt.task).expect("same intent");
    assert_eq!(again.desired(), settled.desired());
    assert_eq!(again.control_version(), settled.control_version());
    assert_eq!(again.latest_selection(), settled.latest_selection());
    assert_eq!(again.is_released(), settled.is_released());
    assert_eq!(db.totals().operations, before.operations);
    assert_eq!(db.totals().claims, u64::from(!settled.is_released()));
    continue_after_recovery(&client, cut, receipt, barrier);
    assert_eq!(
        db.totals().claims,
        u64::from(!matches!(cut, Cut::Remove | Cut::QueuedThenRemove))
    );
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean),
        "{cut:?}"
    );
}

fn reopen(database: &Path, root: &Path) -> ManagedProfile {
    crash::retry_busy(
        || ManagedProfile::open(ProfileOptions::new(database, root)),
        |error| *error == ProfileError::Storage(StoreFailure::Busy),
    )
    .expect("exclusive handoff after kill")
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
    let task = client.task(receipt.task).expect("snapshot");
    assert_eq!(task.control_version(), receipt.control_version);
    assert!(task.revision().get() >= receipt.revision.get());
    receipt
}

// A clean close retires a live writer. On the next open the execution
// may be different but the intent, claim and original receipt must agree.
fn stabilize(client: &ProfileClient, cut: Cut, receipt: Receipt, barrier: &Barrier) {
    eventually(|| {
        let task = client.task(receipt.task).expect("original task");
        assert_eq!(task.control_version(), receipt.control_version);
        match cut {
            Cut::Created => {
                task.creation() == Creation::Ready
                    && client.blocker(receipt.task) == Ok(Some(TaskBlocker::Selection))
            }
            Cut::Queued | Cut::QueuedThenRemove | Cut::Pause | Cut::Paused | Cut::Reselected => {
                task.creation() == Creation::Ready
                    && task.desired() == Desired::Paused
                    && task.latest_selection().is_some()
                    && task.confirmed_selection().is_none()
            }
            Cut::Remove => task.is_released() && task.desired() == Desired::Removed,
            Cut::Selected | Cut::Confirmed | Cut::Sealed | Cut::Resume => {
                task.execution().id.get() != barrier.writer
                    && running(&task)
                    && client.blocker(receipt.task) == Ok(Some(TaskBlocker::NetworkConfirmation))
            }
        }
    });
}

fn continue_after_recovery(client: &ProfileClient, cut: Cut, receipt: Receipt, barrier: &Barrier) {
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
            return stabilize(client, Cut::Remove, removed, barrier);
        }
        Cut::Remove | Cut::Selected | Cut::Confirmed | Cut::Sealed | Cut::Resume => return,
    };
    stabilize(client, Cut::Resume, next, barrier);
    if cut == Cut::Reselected {
        client
            .open_reader(task_id, file(1))
            .expect("new selection")
            .close()
            .expect("release reader");
        assert!(client.open_reader(task_id, file(2)).is_err());
    }
}
