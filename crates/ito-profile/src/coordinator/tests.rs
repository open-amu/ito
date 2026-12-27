//! Session pressure and failed releases must never displace an active reader
//! or strand a different task. No data can arrive without a network grant.

use crate::{FileId, ProfileClient, ProfileError, ReadStatus, TaskBlocker};
use crate::{ManagedProfile, Metainfo, PrincipalId, ProfileOptions, Receipt, ShutdownState};
use ito_domain::{Creation, Desired};
use ito_fs::create_private_directory;
use ito_ports::{
    files::{FileStore, PayloadRoot},
    store::StoreFailure,
};
use std::fs;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use std::time::Instant;

const TORRENT: &[u8] = b"d4:infod5:filesld6:lengthi0e4:pathl1:aeed6:lengthi1e4:pathl1:beee4:name1:x12:piece lengthi16384e6:pieces20:\
    \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";

fn eventually(mut check: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(45);
    while !check() {
        assert!(Instant::now() < limit, "session did not progress");
        std::thread::yield_now();
    }
}

fn add(app: &ProfileClient, file_id: u64) -> Receipt {
    let (input, sources) = Metainfo::extract(TORRENT).expect("single byte");
    let new = || app.request().expect("key");
    let row = app.create(new(), &input, &sources).expect("create");
    let file = FileId::new(file_id).expect("payload");
    app.select(new(), row.task, row.control_version, &[file])
        .expect("selection")
}

fn profile() -> (
    MutexGuard<'static, ()>,
    tempfile::TempDir,
    ManagedProfile,
    ProfileClient,
) {
    // The capacity test needs every native slot in the process.
    static SESSIONS: Mutex<()> = Mutex::new(());
    let sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("private database");
    create_private_directory(&root).expect("private output");
    let options = ProfileOptions::new(db.join("tasks.db"), root);
    let host = ManagedProfile::create(options).expect("profile");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    (sessions, temp, host, app)
}

#[test]
fn a_completed_session_yields_its_slot_to_the_ninth_task_without_losing_its_files() {
    let (_sessions, _temp, mut host, app) = profile();
    let mut active = Vec::new();
    for index in 0..8 {
        let task = add(&app, if index == 0 { 1 } else { 2 }).task;
        eventually(|| app.task(task).expect("task").checkpoint_serial().is_some());
        active.push(task);
    }
    let first = active[0];
    let old = app.task(first).expect("initial");
    eventually(|| {
        app.completion(first)
            .expect("completion")
            .is_some_and(|sample| sample.wanted_complete())
    });
    let payload = FileId::new(1).expect("empty file");
    let mut reader = app.open_reader(first, payload).expect("active reader");
    assert!(!app.shared.playback.idle(first));
    let ninth = add(&app, 2).task;
    eventually(|| app.blocker(ninth) == Ok(Some(TaskBlocker::Capacity)));
    assert_eq!(
        app.task(first).expect("pinned").execution(),
        old.execution()
    );
    assert_eq!(
        reader.read_at(0, &mut [0], Duration::ZERO),
        Ok(ReadStatus::TimedOut)
    );
    reader.close().expect("eligible to yield");
    eventually(|| {
        app.task(ninth)
            .expect("granted")
            .checkpoint_serial()
            .is_some()
    });
    let retained = app.task(first).expect("still owned");
    assert_eq!(retained.creation(), Creation::Ready);
    assert!(!retained.is_released());
    assert_ne!(retained.execution(), old.execution());
    assert_eq!(retained.desired(), Desired::Run);
    assert_eq!(retained.control_version(), old.control_version());
    assert!(
        app.completion(first)
            .expect("progress")
            .expect("sample")
            .wanted_complete()
    );
    // Reopening must preserve the original selection while the successor
    // obtains independent readback, verification and resume confirmation.
    assert!(matches!(
        app.open_reader(first, payload),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
    eventually(|| app.blocker(first) == Ok(Some(TaskBlocker::Capacity)));
    assert!(
        app.completion(first)
            .expect("progress")
            .expect("sample")
            .wanted_complete()
    );
    let second = active[1];
    let control_version = app.task(second).expect("second task").control_version();
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), second).expect("group");
    let pin = app
        .shared
        .root()
        .expect("root")
        .guard_payloads(&group)
        .expect("delay release");
    app.remove(app.request().expect("key"), second, control_version)
        .expect("free a slot");
    eventually(|| app.blocker(second) == Ok(Some(TaskBlocker::Files)));
    eventually(|| {
        let task = app.task(first).expect("reopened");
        task.checkpoint_serial().is_some()
            && !task.rechecking()
            && task
                .writers()
                .bindings()
                .any(|binding| task.writers().binding_paused(binding) == Some(false))
    });
    let latest = app.task(first).expect("verified");
    assert_eq!(latest.control_version(), retained.control_version());
    assert_eq!(latest.execution(), retained.execution());
    let reopened = app.open_reader(first, payload).expect("reopen reader");
    reopened.close().expect("release lease");
    assert!(!app.task(second).expect("still held").is_released());
    pin.close();
    eventually(|| app.task(second).expect("removed").is_released());
    // A caller deadline cannot give back a slot that is still draining.
    let edit = app.shared.exclusive(ninth).expect("hold final comparison");
    assert_eq!(host.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert_eq!(app.request(), Err(ProfileError::Closed));
    drop(edit);
    assert_eq!(
        host.close(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_missing_lease_blocks_only_its_group_until_the_original_file_returns() {
    let (_sessions, temp, mut host, app) = profile();
    let (input, sources) = Metainfo::extract(TORRENT).expect("single byte");
    let row = app
        .create(app.request().expect("key"), &input, &sources)
        .expect("waiting for selection");
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), row.task).expect("group");
    let lease = temp
        .path()
        .join("output")
        .join(format!(".ito-lease-{}", group.name()));
    let saved = temp.path().join("original");
    fs::rename(&lease, &saved).expect("move the lease aside");
    app.remove(app.request().expect("key"), row.task, row.control_version)
        .expect("remove");
    eventually(|| app.blocker(row.task).expect("profile stays open") == Some(TaskBlocker::Files));
    assert!(!app.task(row.task).expect("held").is_released());
    let other = add(&app, 2);
    eventually(|| {
        app.task(other.task)
            .expect("other")
            .checkpoint_serial()
            .is_some()
    });
    fs::rename(saved, lease).expect("return original lease");
    eventually(|| app.task(row.task).expect("retired").is_released());
    assert_eq!(app.blocker(row.task), Ok(None));
    assert_eq!(
        host.close(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_stopped_writer_can_release_after_its_lease_returns_without_an_exit_survey() {
    use ito_ports::control::ControlStore;

    let (_sessions, _temp, mut host, app) = profile();
    let row = add(&app, 2);
    eventually(|| {
        app.task(row.task)
            .expect("live")
            .checkpoint_serial()
            .is_some()
    });
    let store = &*app.shared.store;
    let history = store.history();
    let task = app.task(row.task).expect("live");
    let binding = task.writers().bindings().next().expect("writer");
    let group = store.manifest(history, row.task).expect("group");
    // The guard permits stopping but blocks the exclusive drain until we
    // observe the original binding's stop acknowledgement.
    let pin = app
        .shared
        .root()
        .expect("root")
        .guard_payloads(&group)
        .expect("hold drain");
    app.remove(app.request().expect("key"), row.task, row.control_version)
        .expect("remove");
    eventually(|| {
        store
            .control_snapshot(history, binding)
            .expect("control")
            .retired
    });
    #[cfg(unix)]
    let (lease, saved) = {
        let lease = _temp
            .path()
            .join("output")
            .join(format!(".ito-lease-{}", group.name()));
        let saved = _temp.path().join("original");
        fs::rename(&lease, &saved).expect("move the lease aside after stop");
        (lease, saved)
    };
    eventually(|| {
        let reason = app.blocker(row.task).expect("profile stays open");
        assert_ne!(reason, Some(TaskBlocker::ExitProof));
        reason == Some(TaskBlocker::Files)
    });
    assert!(!app.task(row.task).expect("held").is_released());
    pin.close();
    #[cfg(unix)]
    fs::rename(saved, lease).expect("return original lease");
    eventually(|| {
        assert_ne!(app.blocker(row.task), Ok(Some(TaskBlocker::ExitProof)));
        app.task(row.task).expect("retired").is_released()
    });
    assert_eq!(
        host.close(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}
