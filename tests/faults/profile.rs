//! Kill a live profile at each accepted intent and on either side of
//! selection readback. Only the replacement process may prove the exit.

#[path = "profile/legacy.rs"]
mod legacy;
#[path = "profile/owner.rs"]
mod owner;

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
    let mut cuts = vec![Created, Queued, QueuedThenRemove];
    if ProcessLock::is_supported() {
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
        let before = db.totals();
        assert_eq!(before.tasks, 1);
        assert_eq!(before.operations, before.receipts);
        assert_eq!(before.receipts, barrier.control);
        let mut profile = reopen(&db.path(), root.path());
        let client = client(&profile);
        let receipt = verify_receipt(&client, &barrier);
        // A replacement can be holding the task's short edit exclusion.
        // Retain the identical window while it transfers custody.
        eventually(|| match owner::replay(&client, cut, receipt) {
            Err(ProfileError::Storage(StoreFailure::Busy)) => false,
            other => {
                assert_eq!(other, Ok(receipt));
                true
            }
        });
        assert_eq!(db.totals().operations, before.operations);
        converge(&client, cut, receipt, &barrier);
        assert_eq!(
            db.totals().claims,
            u64::from(!matches!(cut, Remove | QueuedThenRemove))
        );
        assert_eq!(
            profile.close(Duration::from_secs(20)),
            Ok(ShutdownState::Clean),
            "{cut:?}"
        );
    }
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

fn converge(client: &ProfileClient, cut: Cut, receipt: Receipt, barrier: &Barrier) {
    let task_id = receipt.task;
    let task = || client.task(task_id).expect("snapshot");
    let wait = |condition: &dyn Fn(&Task) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let row = task();
            if condition(&row) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{cut:?} did not converge. Observed {row:?}, blocker {:?}",
                client.blocker(task_id)
            );
            std::thread::yield_now();
        }
    };
    match cut {
        Cut::Created => {
            assert_eq!(task().creation(), Creation::Ready);
            assert_eq!(client.blocker(task_id), Ok(Some(TaskBlocker::Selection)));
            client
                .select(
                    request(client),
                    task_id,
                    receipt.control_version,
                    &[file(2)],
                )
                .expect("choose");
        }
        Cut::Queued | Cut::QueuedThenRemove | Cut::Pause | Cut::Paused => {
            wait(&|row| row.creation() == Creation::Ready);
            assert_eq!(task().desired(), Desired::Paused);
            assert!(task().latest_selection().is_some());
            assert!(task().confirmed_selection().is_none());
            if cut == Cut::QueuedThenRemove {
                client
                    .remove(request(client), task_id, receipt.control_version)
                    .expect("remove before readback");
                wait(&Task::is_released);
                return;
            }
            client
                .resume(request(client), task_id, receipt.control_version)
                .expect("resume");
        }
        Cut::Remove => {
            wait(&Task::is_released);
            assert_eq!(task().desired(), Desired::Removed);
            return;
        }
        Cut::Selected | Cut::Confirmed | Cut::Sealed | Cut::Resume => {}
    }
    wait(&|row| row.execution().id.get() != barrier.writer && running(row));
    assert_eq!(task().latest_selection(), task().confirmed_selection());
    wait(&|_| client.blocker(task_id) == Ok(Some(TaskBlocker::NetworkConfirmation)));
}
