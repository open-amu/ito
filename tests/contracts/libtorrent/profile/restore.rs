//! A host key retained by a backup replays its exact original result.
//! Grants and request windows remain bound to the displaced history.

use super::*;
use ito_ports::store::StoreFailure;
use ito_profile::{InstanceEpoch, InstanceId, ProfileError, Session};

#[test]
fn a_valid_backup_replaces_a_damaged_profile_and_preserves_the_original_files() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let path = db.path().join("tasks.db");
    let backup = db.path().join("backup.db");
    let opts = ProfileOptions::new(&path, root.path());
    let profile = ManagedProfile::create(opts.clone()).expect("create");
    let original = client(&profile);
    let history = original.scope().history();
    let saved = ito_profile::NetworkSettings::new(
        [ito_profile::NetworkCapability::OutboundTcp].into(),
        ito_profile::NetworkLimits::new(16, 16384, 8192).expect("limits"),
    )
    .expect("tcp");
    profile
        .configure_network(saved, Default::default())
        .expect("confirm");
    assert_eq!(profile.network_settings(), Ok(saved));
    profile.backup(&backup).expect("backup");
    assert_eq!(
        profile.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    std::fs::write(&path, b"damaged database").expect("damage");
    std::fs::write(path.with_extension("db-wal"), b"old WAL").expect("journal");
    let restored = ManagedProfile::restore(opts, &backup).expect("restore over damage");
    assert_eq!(
        restored.network_settings(),
        Ok(ito_profile::NetworkSettings::CLOSED)
    );
    let current = client(&restored).scope().history();
    assert_eq!(current.profile, history.profile);
    assert!(current.epoch.get() > history.epoch.get());
    let archived = format!("db.before-{}", current.epoch.get());
    assert_eq!(
        std::fs::read(path.with_extension(&archived)).expect("old main"),
        b"damaged database"
    );
    assert_eq!(
        std::fs::read(path.with_extension(format!("{archived}-wal"))).expect("old WAL"),
        b"old WAL"
    );
    assert_eq!(
        restored.restore_review().expect("no independent history"),
        None
    );
    assert_eq!(
        restored.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn restoring_a_backup_replays_only_the_recorded_host_keys_and_rotates_grants() {
    let db = ito_contracts::Database::temporary();
    let root = ManagedDir::new().expect("root");
    let opts = ProfileOptions::new(db.path(), root.path());
    let backup = db.path().with_extension("backup");
    let profile = ManagedProfile::create(opts.clone()).expect("create");
    let expired = client(&profile);
    let original = client(&profile);
    let torrent = torrent();
    let old = host_id();
    assert_eq!(
        expired.add(old, &torrent, only(1).paused()),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    let row = original.add(old, &torrent, only(1).paused()).expect("task");
    profile.backup(&backup).expect("backup");
    // Record the original owner for the later survey. Get its
    // identity independently of the replacement profile.
    let covered =
        rusqlite::Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("backup")
            .query_row(
                "SELECT instance_id,instance_epoch FROM executions WHERE task_id=?1 AND active=1",
                [row.task.get()],
                |row| {
                    Ok(Session {
                        instance: InstanceId::new(row.get(0)?).expect("instance"),
                        epoch: InstanceEpoch::new(row.get(1)?).expect("epoch"),
                    })
                },
            )
            .expect("original owner");
    let newer = host_id();
    original
        .select(row.task, Some(row.control_version), &[file(3)])
        .expect("post-backup intent");
    let lost = original
        .add(newer, &torrent, only(2).paused())
        .expect("post-backup add");
    let post = original.files(lost.task).expect("later save")[1]
        .saved_path
        .clone()
        .expect("file");
    let old_scope = original.scope();
    let requests = db
        .reader()
        .prepare("SELECT request_id FROM receipts ORDER BY operation_id")
        .expect("old history")
        .query_map([], |row| row.get::<_, u64>(0))
        .expect("requests")
        .collect::<Result<Vec<_>, _>>()
        .expect("old keys");
    assert_eq!(requests.len(), 3);
    assert_eq!(
        profile.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    let restored = ManagedProfile::restore(opts, &backup).expect("activate");
    let app = client(&restored);
    assert_eq!(profile.profile_id(), restored.profile_id());
    assert_ne!(original.scope().history(), app.scope().history());
    assert_eq!(
        original.task_view(row.task).err(),
        Some(ProfileError::Closed)
    );
    let before = db.totals();
    assert_eq!(app.add(old, &torrent, only(1).paused()), Ok(row));
    assert_eq!(
        app.add(old, &torrent, only(3).paused()),
        Err(ProfileError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(db.totals(), before);
    eventually(|| {
        app.task_view(row.task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::Restore)
    });
    assert_eq!(
        app.select(row.task, Some(row.control_version), &[file(2)]),
        Err(ProfileError::Storage(StoreFailure::RecoveryRequired))
    );
    assert_eq!(db.totals(), before);
    let review = restored.restore_review().expect("independent history");
    if !ito_contracts::crash::temp_exit_proof() {
        assert_eq!(review, None);
        assert_eq!(db.totals(), before);
        assert!(post.is_file());
        assert_eq!(
            restored.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
        return;
    }
    let review = review.expect("clean handoff");
    assert_eq!(review.history, app.scope().history());
    assert_eq!(review.previous, old_scope.history());
    assert!(review.sessions.contains(&covered));
    assert_eq!(review.tasks, [row.task]);
    assert_eq!(review.additional, [lost.task]);
    let mut foreign = review.clone();
    foreign.history = review.previous;
    assert!(!restored.verify_restore(&foreign).expect("wrong history"));
    foreign = review.clone();
    foreign.nonce[0] ^= 1;
    assert!(!restored.verify_restore(&foreign).expect("wrong opening"));
    let mut incomplete = review.clone();
    incomplete.sessions.clear();
    assert!(!restored.verify_restore(&incomplete).expect("incomplete"));
    let mut wrong = review.clone();
    wrong.additional.clear();
    assert!(!restored.verify_restore(&wrong).expect("omitted container"));
    let mut stale = review.clone();
    stale.watermark += 1;
    assert!(!restored.verify_restore(&stale).expect("wrong watermark"));
    assert_eq!(db.totals(), before);
    let extra = root.path().join(".ito").join("unexplained");
    std::fs::create_dir(&extra).expect("interference");
    assert!(
        !restored
            .verify_restore(&review)
            .expect("recheck physical inventory")
    );
    assert!(extra.is_dir());
    std::fs::remove_dir(extra).expect("remove the test directory");
    assert_eq!(db.totals(), before);
    assert!(
        restored
            .verify_restore(&review)
            .expect("independent inventory")
    );
    assert_eq!(restored.restore_review().expect("verified"), None);
    let verified = db.totals();
    assert!(!restored.verify_restore(&review).expect("consumed"));
    assert_eq!(db.totals(), verified);
    assert_eq!(
        app.task_view(row.task).expect("visible").record.desired,
        Desired::Paused
    );
    assert_eq!(app.add(old, &torrent, only(1).paused()), Ok(row));
    assert!(app.files(row.task).expect("original")[0].selected);
    let fresh = app
        .add(newer, &torrent, only(2).paused())
        .expect("absent key is fresh");
    assert_ne!(fresh.task, row.task);
    let current = app.files(fresh.task).expect("new save")[1]
        .saved_path
        .clone()
        .expect("file");
    assert_ne!(current, post);
    assert!(post.is_file() && current.is_file());
    assert_eq!(app.add(newer, &torrent, only(2).paused()), Ok(fresh));
    assert_eq!(db.totals().receipts, before.receipts + 1);
    app.remove(row.task, Some(row.control_version))
        .expect("remove");
    eventually(|| app.task_view(row.task).expect("tombstone").record.released);
    assert_eq!(
        restored.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    // The application identifier spans restore. The internal request
    // identities, including the one in the backup, do not.
    use ito_ports::acceptance::AcceptanceStore;
    let (store, lock) = ito_sqlite::ProcessLock::open(
        &db.path(),
        Some(profile.profile_id()),
        ito_runtime::SystemClock,
    )
    .expect("independent host");
    for request in requests {
        assert_eq!(
            store.receipt(
                old_scope,
                ito_domain::RequestId::new(request).expect("request")
            ),
            Err(StoreFailure::WrongEpoch)
        );
    }
    store.close().expect("close");
    lock.cancel_startup().expect("no writers");
}
