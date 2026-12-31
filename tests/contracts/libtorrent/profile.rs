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
    Activity, CreationStage, Desired, ManagedProfile, Metainfo, PrincipalId, ProfileClient,
    ProfileOptions, Projection, SelectionStatus, ShutdownState, TaskBlocker, TaskView,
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

fn request(client: &ProfileClient) -> ito_profile::ProfileRequest {
    client.request().expect("issue request")
}

#[test]
fn the_profile_drives_a_queued_choice_pause_resume_and_removal_without_host_turns() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("open");
    let client = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let create = request(&client);
    let first = client.create(create, &info, &sources).expect("commit");
    let task = || client.task_view(first.task).expect("snapshot");
    let choose = request(&client);
    let accepted = client
        .select(choose, first.task, first.control_version, &[file(2)])
        .expect("queued");
    eventually(|| running(&task()));
    assert_eq!(task().record.creation, CreationStage::Bound);
    assert_eq!(
        client.create(create, &info, &sources).expect("replay"),
        first
    );
    assert_eq!(
        client
            .select(choose, first.task, first.control_version, &[file(2)])
            .expect("replay"),
        accepted
    );
    assert!(
        client
            .select(choose, first.task, first.control_version, &[file(1)])
            .is_err()
    );
    let paused = client
        .pause(request(&client), first.task, accepted.control_version)
        .expect("pause");
    eventually(|| {
        let view = task();
        view.record.desired == Desired::Paused && view.status.activity == Activity::Idle
    });
    let resumed = client
        .resume(request(&client), first.task, paused.control_version)
        .expect("resume");
    eventually(|| running(&task()));
    client
        .remove(request(&client), first.task, resumed.control_version)
        .expect("remove");
    eventually(|| task().record.released);
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
    assert!(client.task_view(first.task).is_err());
}
