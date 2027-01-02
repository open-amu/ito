//! Native capacity tests share all eight slots under one lock. Tests that
//! step one registration at a time can also begin without a coordinator.

pub(crate) mod backup;
mod commands;
pub(crate) mod interruption;
pub(crate) use commands::{
    host_id, next_window, receipt, reselect_writer, selection_receipt, unselected, window,
};
#[cfg(unix)]
mod dispatch;
#[cfg(unix)]
pub(crate) use dispatch::Dispatch;

use crate::{
    AddReceipt, FileId, ManagedProfile, PrincipalId, ProfileClient, ProfileOptions, Receipt, Shared,
};
use ito_fs::create_private_directory;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

pub(crate) const SINGLE: &[u8] = b"d4:infod9:file treed1:ad0:d6:lengthi16384e11:pieces root32:\
    \x1b\xd4\xdb\x45\x0a\xbc\x89\x14\xc2\xfa\xc7\x21\xca\xce\x27\x04\
    \xff\x4c\x16\x02\x8e\x6d\x07\x29\x31\x54\xda\xd2\x89\x83\x56\x94\
    eee12:meta versioni2e4:name1:x12:piece lengthi16384ee12:piece layersdee";

pub(crate) const TORRENT: &[u8] = b"d4:infod5:filesld6:lengthi0e4:pathl1:aeed6:lengthi1e4:pathl1:beee4:name1:x12:piece lengthi16384e6:pieces20:\
    \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";

#[track_caller]
pub(crate) fn eventually(mut check: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(45);
    while !check() {
        assert!(Instant::now() < limit, "session did not progress");
        std::thread::yield_now();
    }
}

pub(crate) fn add(app: &ProfileClient, file_id: u64) -> AddReceipt {
    let torrent = crate::Torrent::parse(TORRENT).expect("single byte");
    let file = FileId::new(file_id).expect("payload");
    app.add(
        host_id(),
        &torrent,
        crate::AddOptions::new(crate::FileChoice::Only(vec![file])),
    )
    .expect("add")
}

// Faults must affect the expected user file, never an internal group member
// or a different task with the same torrent.
#[track_caller]
pub(crate) fn saved_path(
    app: &ProfileClient,
    task: crate::TaskId,
    file_id: FileId,
    expected: PathBuf,
) -> PathBuf {
    let file = app
        .files(task)
        .expect("file list")
        .into_iter()
        .find(|file| file.file_id == file_id)
        .expect("selected file");
    assert!(file.selected && !file.missing);
    assert_eq!(file.saved_path.as_ref(), Some(&expected));
    assert!(expected.is_file());
    expected
}

pub(crate) fn sessions() -> MutexGuard<'static, ()> {
    // The capacity test needs every native slot in the process.
    static SESSIONS: Mutex<()> = Mutex::new(());
    SESSIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

// Use the real offline ingress for local pieces, including on reopen.
// V1 siblings and normal profile fixtures still register tracked drivers.
pub(crate) fn offline_v2(mut options: ProfileOptions) -> ProfileOptions {
    options.offline_v2 = true;
    options
}

pub(crate) fn offline_profile() -> (
    std::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    ManagedProfile,
    ProfileClient,
) {
    profile_with(offline_v2)
}

pub(crate) fn profile() -> (
    MutexGuard<'static, ()>,
    tempfile::TempDir,
    ManagedProfile,
    ProfileClient,
) {
    profile_with(std::convert::identity)
}

pub(crate) fn profile_with(
    configure: impl FnOnce(ProfileOptions) -> ProfileOptions,
) -> (
    MutexGuard<'static, ()>,
    tempfile::TempDir,
    ManagedProfile,
    ProfileClient,
) {
    let sessions = sessions();
    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("private database");
    create_private_directory(&root).expect("private output");
    let options = ProfileOptions::new(db.join("tasks.db"), root);
    let host = ManagedProfile::create(configure(options)).expect("profile");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    (sessions, temp, host, app)
}

pub(crate) fn unscheduled() -> (tempfile::TempDir, ProfileClient, Receipt) {
    use crate::announce::Announcers;
    use ito_runtime::SystemClock;
    use ito_sqlite::ProcessLock;

    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("database");
    create_private_directory(&root).expect("output");
    let database = db.join("tasks.db");
    let (store, lock) = ProcessLock::create(&database, SystemClock).expect("store");
    let scope = store
        .authorize(PrincipalId::new(1).expect("principal"))
        .expect("grant");
    let options = ProfileOptions::new(database, root);
    let output = options
        .create_roots(store.history().profile)
        .expect("register");
    let shared = Arc::new(
        Shared::new(
            store,
            lock,
            output,
            options,
            ito_tracker::Client::new(Duration::from_secs(1)).expect("tracker"),
            Announcers::new().expect("announcers"),
        )
        .expect("file policy"),
    );
    let client = ProfileClient { shared, scope };
    let input =
        b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    let row = unselected(&client, input);
    (temp, client, row)
}

pub(crate) fn confirmed(bytes: u64) -> (crate::Task, crate::Task, ito_domain::Binding) {
    use ito_domain::{
        Attempt, Binding, BindingId, CreateAttempt, FileManifest, LayoutEntry, ManifestId,
        Selection,
    };
    let (_temp, client, row) = unscheduled();
    let task = client.task(row.task).expect("ready");
    let attempt = CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let writer = Binding {
        id: BindingId::new(1).expect("binding"),
        attempt,
    };
    let bound = task
        .dispatch(attempt)
        .expect("dispatch")
        .bind(writer)
        .expect("binding")
        .0;
    let file_id = FileId::new(1).expect("file");
    let id = ManifestId::new(1).expect("manifest");
    let layout =
        FileManifest::new(id, 1, &[LayoutEntry::Payload { file_id, bytes }]).expect("layout");
    let choice = Selection::new(&layout, id, &[file_id]).expect("selected");
    let selected = bound
        .select(row.task, bound.control_version(), &choice)
        .expect("choice");
    let proof = choice
        .confirm(&layout, choice.selection_version(), &[true])
        .expect("selection");
    let running = selected
        .confirm_selection(writer, &proof)
        .expect("writer")
        .expect("confirmed");
    client.shared.stop();
    client.shared.announcers.join().expect("join");
    (selected, running, writer)
}

// Writer recheck and dispatch tests explicitly demand a picker. Reading a
// sealed file no longer starts one, even when the session pool is empty.
pub(crate) fn request_writer(app: &ProfileClient, task: crate::TaskId) {
    use ito_ports::watch::WatchStore;
    let current = app.task(task).expect("sealed task");
    assert!(current.direct_playback().is_some());
    assert!(
        app.shared
            .demand
            .request_reader(&current, app.shared.demand.now())
    );
    app.shared.store.wake();
}
