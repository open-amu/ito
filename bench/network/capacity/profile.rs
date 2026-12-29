//! Keep the application blocked on stdin while the observer counts idle
//! resources. Exercise an existing task on every subsequent open.

#[cfg(target_os = "linux")]
pub(super) mod download;

use super::{LIMIT, input, sample};
use ito_profile::{
    Activity, CreationStage, FileId, ManagedProfile, Metainfo, PrincipalId, ProfileClient,
    ProfileError, ProfileOptions, SelectionStatus, ShutdownState, SourceList, StoreFailure,
    TaskBlocker, TaskId,
};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(45);

fn client(profile: &ManagedProfile) -> ProfileClient {
    profile
        .client(PrincipalId::new(1).expect("owner"))
        .expect("client")
}

// Concurrent session starts can exhaust the admission budget. Only retry
// Busy, keeping the original request outside the submission loop.
fn admitted<T>(mut submit: impl FnMut() -> Result<T, ProfileError>) -> T {
    let start = Instant::now();
    loop {
        match submit() {
            Ok(result) => return result,
            Err(ProfileError::Storage(StoreFailure::Busy)) if start.elapsed() < WAIT => {
                std::thread::park_timeout(Duration::from_millis(10));
            }
            Err(error) => panic!("profile admission failed: {error:?}"),
        }
    }
}

fn select(client: &ProfileClient, info: &Metainfo, sources: &SourceList) -> TaskId {
    let create = admitted(|| client.request());
    let first = admitted(|| client.create(create, info, sources));
    let select = admitted(|| client.request());
    let file = FileId::new(1).expect("file");
    admitted(|| client.select(select, first.task, first.control_version, &[file]));
    first.task
}

fn ready(client: &ProfileClient, tasks: &[TaskId]) {
    let deadline = Instant::now() + WAIT;
    while !tasks.iter().all(|&task_id| {
        let view = client.task_view(task_id).expect("task");
        view.record.creation == CreationStage::Bound
            && matches!(view.record.selection, Some(SelectionStatus::Confirmed(_)))
            && view.record.completion().is_some()
            && !view.record.paused
            && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
    }) {
        assert!(Instant::now() < deadline, "writer did not settle");
        std::thread::park_timeout(Duration::from_millis(10));
    }
}

pub(super) fn idle() {
    let count: usize = input().parse().expect("session count");
    assert!(matches!(count, 1 | LIMIT));
    let work = tempfile::tempdir().expect("profile");
    let root = tempfile::tempdir().expect("root");
    let mut options = ProfileOptions::new(work.path().join("state.db"), root.path());
    let mut task_ids = Vec::new();
    let mut metadata =
        b"d4:infod6:lengthi16384e4:name1:x12:piece lengthi16384e6:pieces20:".to_vec();
    metadata.extend_from_slice(
        b"\x7d\xb6\x7b\xac\xee\xec\xb3\xa4\x20\xbf\x37\xa7\xbe\xca\x4a\x45\x18\x5f\x8f\x3c",
    );
    metadata.extend_from_slice(b"ee");
    let (info, sources) = Metainfo::extract(&metadata).expect("single piece");
    sample("baseline", Duration::ZERO);
    for cycle in 0..=10 {
        let started = Instant::now();
        let mut profile = if cycle == 0 {
            let profile = ManagedProfile::create(options.clone()).expect("create");
            options = options.expected(profile.profile_id());
            let owner = client(&profile);
            task_ids.extend((0..count).map(|_| select(&owner, &info, &sources)));
            profile
        } else {
            ManagedProfile::open(options.clone()).expect("reopen")
        };
        let owner = client(&profile);
        ready(&owner, &task_ids);
        sample("idle", started.elapsed());
        ready(&owner, &task_ids);
        let closing = Instant::now();
        assert_eq!(profile.close(WAIT), Ok(ShutdownState::Clean));
        drop(owner);
        drop(profile);
        sample("closed", closing.elapsed());
    }
}
