//! A caller can leave a profile running without scheduling any driver work.

#[path = "profile/capacity.rs"]
mod capacity;
#[path = "profile/deletion.rs"]
mod deletion;
#[path = "../../faults/profile.rs"]
mod faults;
#[path = "profile/keys.rs"]
mod keys;
#[path = "profile/lifecycle.rs"]
mod lifecycle;
#[path = "profile/reader.rs"]
mod reader;
#[path = "profile/restore.rs"]
mod restore;
#[path = "profile/saved.rs"]
mod saved;
#[path = "profile/survivors.rs"]
mod survivors;
use super::{ManagedDir, file, pieces};
use ito_profile::{
    Activity, AddOptions, AddReceipt, CreationStage, Desired, FileChoice, HostTaskId,
    ManagedProfile, PrincipalId, ProfileClient, ProfileOptions, Projection, SelectionStatus,
    ShutdownState, TaskBlocker, TaskView, Torrent,
};
use std::time::{Duration, Instant};

fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "profile did not converge");
        std::thread::yield_now();
    }
}

// A previous completion can survive retirement. A reader still needs
// this writer to confirm its selection and finish its own check.
fn running(view: &TaskView) -> bool {
    let record = &view.record;
    record.creation == CreationStage::Bound
        && record.desired == Desired::Run
        && !record.paused
        && matches!(record.selection, Some(SelectionStatus::Confirmed(key)) if Some(key) == record.latest_selection)
        && record.completion().is_some()
        && matches!(
            view.status.activity,
            Activity::Transferring
                | Activity::Sharing
                | Activity::Blocked(TaskBlocker::NetworkConfirmation)
                | Activity::Idle
        )
}

fn client(profile: &ManagedProfile) -> ProfileClient {
    profile
        .client(PrincipalId::new(1).expect("owner"))
        .expect("grant")
}

fn host_id() -> HostTaskId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    HostTaskId::from_bytes(u128::from(NEXT.fetch_add(1, Ordering::Relaxed)).to_be_bytes())
}

fn torrent() -> Torrent {
    Torrent::parse(&pieces::metadata()).expect("torrent")
}

fn only(index: u64) -> AddOptions {
    AddOptions::new(FileChoice::Only(vec![file(index)]))
}

#[test]
fn the_profile_drives_a_queued_choice_pause_resume_and_removal_without_host_turns() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("open");
    let client = client(&profile);
    let key = host_id();
    let torrent = torrent();
    let first = client.add(key, &torrent, only(2)).expect("commit");
    let task = || client.task_view(first.task).expect("snapshot");
    eventually(|| running(&task()));
    assert_eq!(task().record.creation, CreationStage::Bound);
    assert_eq!(client.add(key, &torrent, only(2)), Ok(first));
    assert_eq!(
        client.select(first.task, Some(first.control_version), &[file(2)]),
        Ok(first.control_version)
    );
    let conflict = Err(ito_profile::ProfileError::Storage(
        ito_profile::StoreFailure::RequestConflict,
    ));
    assert_eq!(client.add(key, &torrent, only(1)), conflict);
    assert_eq!(
        client.add(
            key,
            &Torrent::parse(&pieces::different_content()).expect("different piece"),
            only(2)
        ),
        conflict
    );
    let paused = client
        .pause(first.task, Some(first.control_version))
        .expect("pause");
    assert_eq!(client.pause(first.task, None), Ok(paused));
    assert_eq!(client.add(key, &torrent, only(2)), Ok(first));
    eventually(|| {
        let view = task();
        view.record.desired == Desired::Paused && view.status.activity == Activity::Idle
    });
    let resumed = client.resume(first.task, Some(paused)).expect("resume");
    eventually(|| running(&task()));
    client.remove(first.task, Some(resumed)).expect("remove");
    eventually(|| task().record.released);
    let tombstone = task().record;
    assert_eq!(
        client.remove(first.task, None),
        Ok(tombstone.control_version)
    );
    assert_eq!(client.add(key, &torrent, only(2)), Ok(first));
    assert_eq!(client.add(key, &torrent, only(1)), conflict);
    assert_eq!(task().record, tombstone);
    let later = client
        .add(host_id(), &torrent, only(2).paused())
        .expect("new intent");
    assert_ne!(later.task, first.task);
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
    assert!(client.task_view(first.task).is_err());
}

#[test]
fn the_original_choice_preserves_all_or_explicit_but_ignores_member_order() {
    use ito_contracts::{Database, Totals};
    use ito_profile::{ProfileError, StoreFailure};
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let profile =
        ManagedProfile::create(ProfileOptions::new(db.path(), root.path())).expect("create");
    let app = client(&profile);
    let key = host_id();
    let torrent = torrent();
    let add = |members| {
        app.add(
            key,
            &torrent,
            AddOptions::new(FileChoice::Only(members)).paused(),
        )
    };
    for invalid in [vec![file(1), file(1)], vec![file(4)]] {
        assert_eq!(
            add(invalid),
            Err(ProfileError::Storage(StoreFailure::InvalidPlan))
        );
        assert_eq!(db.totals(), Totals::default());
        assert!(!root.path().join("test").exists());
    }
    let original = add(vec![file(3), file(1), file(2)]).expect("three files");
    assert_eq!(add(vec![file(1), file(2), file(3)]), Ok(original));
    assert_eq!(
        app.add(key, &torrent, AddOptions::default().paused()),
        Err(ProfileError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(
        app.select(original.task, None, &[file(2), file(3), file(1)]),
        Ok(original.control_version)
    );
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}
