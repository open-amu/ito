//! Each registered directory has its own lock and file identity.
//! Reordering the directories must leave existing tasks where they are.

mod cleanup;
mod interruption;
#[cfg(unix)]
mod outage;
mod recovery;

use crate::{
    AddOptions, AddReceipt, FileId, ManagedProfile, PrincipalId, ProfileClient, ProfileError,
    ProfileOptions, ShutdownState, StoreFailure, Torrent, create_private_directory, fixture,
};
use ito_fs::Root;
use ito_ports::files::{FileIdentity, FileStore};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(10);

fn create() -> (
    std::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    ManagedProfile,
    ProfileClient,
) {
    fixture::profile_with(|options| {
        let extra = options.root.with_file_name("second");
        create_private_directory(&extra).expect("private second root");
        fixture::offline_v2(options)
            .additional_roots(&[extra])
            .expect("two roots")
    })
}

fn client(host: &ManagedProfile) -> ProfileClient {
    host.client(PrincipalId::new(1).expect("principal"))
        .expect("authorize")
}

fn options(base: &Path, default: &str, extra: &str) -> ProfileOptions {
    single(base, default)
        .additional_roots(&[base.join(extra)])
        .expect("two roots")
}

fn single(base: &Path, name: &str) -> ProfileOptions {
    ProfileOptions::new(base.join("db").join("tasks.db"), base.join(name))
}

fn paused(base: &Path, name: &str) -> AddOptions {
    AddOptions::default().paused().output(base.join(name))
}

fn torrent() -> Torrent {
    Torrent::parse(fixture::TORRENT).expect("two files")
}

fn saved(app: &ProfileClient, row: AddReceipt, root: &Path) -> PathBuf {
    fixture::saved_path(
        app,
        row.task,
        FileId::new(2).expect("payload"),
        root.join("x").join("b"),
    )
}

fn token(app: &ProfileClient, row: AddReceipt) -> FileIdentity {
    let store = &app.shared.store;
    store
        .manifest_header(store.history(), row.task)
        .expect("header")
        .root
}

#[test]
fn the_profile_holds_each_registration_until_clean_shutdown() {
    let (_sessions, temp, host, _app) = create();
    let locked = ["output", "second"].map(|name| {
        matches!(
            Root::open_downloads(&temp.path().join(name)),
            Err(StoreFailure::Busy)
        )
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(locked, [true, true]);
    let reversed = options(temp.path(), "second", "output");
    let roots = reversed.open_roots().expect("released");
    assert_eq!(roots.expected(), Some(host.profile_id()));
    assert_eq!(roots.identities().count(), 2);
}

#[test]
fn a_new_default_changes_fresh_additions_but_cannot_redirect_a_replay() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let (first, second) = (base.join("output"), base.join("second"));
    let (a, b) = (fixture::host_id(), fixture::host_id());
    let torrent = torrent();
    let default = AddOptions::default().paused();
    let one = app.add(a, &torrent, default.clone()).expect("default");
    let two = app.add(b, &torrent, paused(base, "second")).expect("other");
    let tokens = [one, two].map(|row| token(&app, row));
    assert_ne!(tokens[0], tokens[1]);
    // Equal torrent paths on different roots are separate user files.
    let left = saved(&app, one, &first);
    let right = saved(&app, two, &second);
    fs::write(&left, b"a").expect("valid piece");
    fs::write(&right, b"b").expect("different piece");
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));

    let reopened =
        ManagedProfile::open(options(base, "second", "output").expected(host.profile_id()))
            .expect("reverse order");
    let app = client(&reopened);
    let before = [one, two].map(|row| app.task(row.task).expect("paused"));
    let next = fixture::next_window(&app);
    assert_eq!(
        app.add(a, &torrent, default.clone()),
        Err(StoreFailure::RequestConflict.into())
    );
    assert_eq!(app.add(a, &torrent, paused(base, "output")), Ok(one));
    assert_eq!(app.add(b, &torrent, default.clone()), Ok(two));
    assert_eq!(
        app.add(b, &torrent, paused(base, "output")),
        Err(StoreFailure::RequestConflict.into())
    );
    assert_eq!(fixture::window(&app), next);
    assert_eq!(
        [one, two].map(|row| app.task(row.task).expect("unchanged")),
        before
    );
    assert_eq!([one, two].map(|row| token(&app, row)), tokens);
    assert_eq!(fs::read(saved(&app, one, &first)).expect("left"), b"a");
    assert_eq!(fs::read(saved(&app, two, &second)).expect("right"), b"b");
    let fresh = app
        .add(fixture::host_id(), &torrent, default)
        .expect("new default");
    assert_eq!(token(&app, fresh), tokens[1]);
    assert!(second.join("x(1)").join("b").is_file());
    assert!(!first.join("x(1)").exists());
    assert_eq!(reopened.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn an_unregistered_output_never_falls_back_or_spends_the_host_key() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let unknown = base.join("other");
    create_private_directory(&unknown).expect("not registered");
    let key = fixture::host_id();
    let torrent = torrent();
    let next = fixture::next_window(&app);
    assert_eq!(
        app.add(key, &torrent, paused(base, "other")),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(fixture::window(&app), next);
    assert_eq!(unknown.read_dir().expect("unchanged").count(), 0);
    assert!(!base.join("output").join("x").exists());
    let row = app
        .add(key, &torrent, paused(base, "second"))
        .expect("still fresh");
    saved(&app, row, &base.join("second"));
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
