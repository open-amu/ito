//! The application owns a private output root. Only selected files are
//! visible. An existing file or directory never becomes a writable target.

use super::*;
use std::fs;

const CLOSE: Duration = Duration::from_secs(10);
const SINGLE: &[u8] =
    b"d4:infod6:lengthi1e4:name5:x.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";

fn choose(app: &ProfileClient, bytes: &[u8], index: u64) -> ito_profile::TaskId {
    app.add(
        host_id(),
        &Torrent::parse(bytes).expect("metadata"),
        only(index),
    )
    .expect("reserve")
    .task
}

#[test]
fn creation_makes_only_the_private_leaf_and_a_single_file_keeps_its_extension() {
    let db = ManagedDir::new().expect("database");
    let parent = ManagedDir::new().expect("parent");
    let root = parent.path().join("Ito");
    let options = ProfileOptions::new(db.path().join("tasks.db"), &root);
    let profile = ManagedProfile::create(options).expect("make missing root");
    let app = client(&profile);
    fs::write(root.join("X.MKV"), b"foreign").expect("older file");
    choose(&app, SINGLE, 1);
    assert!(root.join("x(1).mkv").is_file());
    assert_eq!(fs::read(root.join("X.MKV")).expect("preserved"), b"foreign");
    assert!(root.join(".ito").is_dir());
    assert_eq!(fs::read_dir(&root).expect("root").count(), 4);
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
}

#[test]
fn choosing_one_file_preserves_the_torrent_folder_without_adopting_a_strangers_folder() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("register");
    let app = client(&profile);
    fs::create_dir(root.path().join("test")).expect("existing folder");
    choose(&app, &pieces::metadata(), 2);
    assert!(root.path().join("test(1)/b").is_file());
    assert_eq!(
        fs::read_dir(root.path().join("test"))
            .expect("existing")
            .count(),
        0
    );
    assert_eq!(
        fs::read_dir(root.path().join("test(1)"))
            .expect("selected")
            .count(),
        1
    );
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
}

fn return_file(reopen_again: bool) {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let app = client(&profile);
    let task = choose(&app, &pieces::metadata(), 2);
    eventually(|| running(&app.task_view(task).expect("first writer")));
    let before = app.task_view(task).expect("first").record;
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    let path = root.path().join("test/b");
    let away = root.path().join("away");
    fs::rename(&path, &away).expect("move out of folder");

    let host = ManagedProfile::open(options.clone()).expect("open missing");
    let app = client(&host);
    eventually(|| {
        app.task_view(task).expect("missing").status.activity
            == Activity::Blocked(TaskBlocker::Files)
    });
    let files = app.files(task).expect("identify missing file");
    assert!(files[1].missing && files[1].saved_path.is_none());
    assert!(
        files[1].selected,
        "missing choice still belongs to this task"
    );
    assert_eq!(files[1].verified_bytes, None);
    assert!(files[0].saved_path.is_none() && !files[0].missing);
    let (host, app) = if reopen_again {
        assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
        let next = ManagedProfile::open(options).expect("reopen still missing");
        let app = client(&next);
        let files = app.files(task).expect("still absent");
        assert!(files[1].missing && files[1].selected);
        assert_eq!(files[1].verified_bytes, None);
        (next, app)
    } else {
        (host, app)
    };
    fs::rename(&away, &path).expect("put back");
    eventually(|| running(&app.task_view(task).expect("automatically recheck")));
    let current = app.task_view(task).expect("verified").record;
    assert_eq!(before.control_version, current.control_version);
    assert_eq!(current.desired, Desired::Run);
    let files = app.files(task).expect("selected");
    assert!(files[1].selected && !files[1].missing);
    assert_eq!(files[1].saved_path.as_ref(), Some(&path));
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
}

#[test]
fn putting_back_a_missing_file_recovers_the_same_choice_without_a_new_command() {
    return_file(false);
}

#[test]
fn a_missing_file_put_back_after_a_second_reopen_still_recovers_the_choice() {
    return_file(true);
}

#[test]
fn an_older_layout_is_refused_before_touching_the_database_or_the_seal() {
    use ito_runtime::SystemClock;
    use ito_sqlite::ProcessLock;
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let path = db.path().join("tasks.db");
    let (store, lock) = ProcessLock::create(&path, SystemClock).expect("old store");
    ito_fs::Root::register(root.path(), store.history().profile)
        .expect("private layout")
        .close();
    store.close().expect("close");
    lock.cancel_startup().expect("unused");
    let marker = root.path().join(".ito-owner");
    let life = path.with_extension("db.ito-life");
    let snapshot = || {
        [&path, &life, &marker]
            .map(fs::read)
            .map(|result| result.expect("unchanged files"))
    };
    let before = snapshot();
    let options = ProfileOptions::new(&path, root.path());
    assert_eq!(
        ManagedProfile::open(options).err(),
        Some(ito_profile::ProfileError::UnsupportedLayout)
    );
    assert_eq!(before, snapshot());
    assert!(!root.path().join(".ito").exists());
}

#[test]
fn a_later_choice_cannot_reuse_a_vacated_collision_spelling() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("register");
    let app = client(&profile);
    let bytes = b"d4:infod5:filesld6:lengthi1e4:pathl1:aeed6:lengthi1e4:pathl1:beed6:lengthi1e4:pathl4:b(1)eee4:name4:test12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let torrent = Torrent::parse(bytes).expect("three names");
    let row = app
        .add(host_id(), &torrent, only(1).paused())
        .expect("paused selection");
    let select = |previous, index| {
        app.select(row.task, Some(previous), &[file(index)])
            .expect("reserve next file")
    };
    let first = row.control_version;
    let base = root.path().join("test");
    fs::write(base.join("b"), b"stranger").expect("occupy");
    let second = select(first, 2);
    fs::rename(base.join("b(1)"), base.join("renamed")).expect("vacate second");
    let third = select(second, 3);
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    let profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    assert_eq!(
        app.task_view(row.task)
            .expect("last selection")
            .record
            .control_version,
        third
    );
    let entries = app.files(row.task).expect("stable paths");
    assert_eq!(entries.len(), 3);
    for (entry, name) in entries.iter().zip(["a", "renamed", "b(1)(1)"]) {
        assert_eq!(entry.saved_path.as_deref(), Some(base.join(name).as_path()));
        assert!(!entry.missing);
    }
    assert_eq!(fs::read(base.join("b")).expect("protected"), b"stranger");
    assert!(!base.join("b(1)").exists());
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
}

#[cfg(unix)]
#[test]
fn repeated_separators_in_the_save_directory_do_not_multiply_the_listing() {
    let db = ManagedDir::new().expect("db");
    let parent = ManagedDir::new().expect("parent");
    let raw = format!("{}{}Ito", parent.path().display(), "/".repeat(8192));
    let options = ProfileOptions::new(db.path().join("tasks.db"), raw);
    let profile = ManagedProfile::create(options).expect("root");
    let app = client(&profile);
    let task = choose(&app, SINGLE, 1);
    let files = app.files(task).expect("one file");
    let actual = files[0].saved_path.as_ref().expect("verified path");
    let expected = parent.path().join("Ito/x.mkv");
    assert_eq!(actual.as_os_str().len(), expected.as_os_str().len());
    assert_eq!(actual, &expected);
    assert!(actual.is_file());
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
}

#[test]
fn replay_recognizes_equivalent_encoding_labels_but_rejects_a_changed_title() {
    use ito_profile::{ProfileError, StoreFailure};
    let db = ito_contracts::Database::temporary();
    let root = ManagedDir::new().expect("root");
    let opts = ProfileOptions::new(db.path(), root.path());
    let profile = ManagedProfile::create(opts.clone()).expect("create");
    let app = client(&profile);
    let key = host_id();
    let encoded = |label: &str| {
        let mut metadata = format!("d8:encoding{}:{label}", label.len()).into_bytes();
        metadata.extend_from_slice(
            b"4:infod6:lengthi3e4:name6:\xd6\xd0.mkv\
            12:piece lengthi16384e6:pieces20:12345678901234567890ee",
        );
        Torrent::parse(&metadata).expect("layout")
    };
    let original = encoded("gb2312");
    let equivalent = encoded("GBK");
    let different = encoded("windows-1252");
    assert_eq!(original.title(), "中.mkv");
    assert_eq!(original.title(), equivalent.title());
    assert_ne!(original.title(), different.title());
    let row = app.add(key, &original, only(1).paused()).expect("admit");
    let verify = |client: &ProfileClient| {
        let before = db.totals();
        assert_eq!(client.add(key, &equivalent, only(1).paused()), Ok(row));
        assert_eq!(
            client.add(key, &different, only(1).paused()),
            Err(ProfileError::Storage(StoreFailure::RequestConflict))
        );
        assert_eq!(db.totals(), before);
        assert_eq!(
            client
                .task_view(row.task)
                .expect("original")
                .title
                .as_deref(),
            Some("中.mkv")
        );
    };
    verify(&app);
    app.remove(row.task, Some(row.control_version))
        .expect("remove");
    eventually(|| app.task_view(row.task).expect("tombstone").record.released);
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    let profile = ManagedProfile::open(opts).expect("reopen tombstone");
    verify(&client(&profile));
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
}
