//! A saved request and a cached grant from the displaced database must
//! both fail even when the task is present in the backup.

use super::*;
use ito_ports::{
    recovery::{ProfileInventory, RecoverySurvey},
    store::{History, StoreFailure},
};
use ito_profile::{InstanceEpoch, InstanceId, ProfileError, Session};

struct Empty(Option<ito_domain::Session>);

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
    profile.backup(&backup).expect("backup");
    assert_eq!(
        profile.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    std::fs::write(&path, b"damaged database").expect("damage");
    std::fs::write(path.with_extension("db-wal"), b"old WAL").expect("journal");
    let restored = ManagedProfile::restore(opts, &backup).expect("restore over damage");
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
        restored.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

impl RecoverySurvey for Empty {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        Some(ProfileInventory {
            history,
            sessions: self.0.into_iter().collect(),
            writers: Vec::new(),
        })
    }
}

#[test]
fn restoring_an_idle_backup_rotates_grants_and_rejects_requests_from_both_histories() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let opts = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let backup = db.path().join("backup.db");
    let profile = ManagedProfile::create(opts.clone()).expect("create");
    let expired = client(&profile);
    let original = client(&profile);
    assert!(expired.request().is_err());
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let old = request(&original);
    let row = original.create(old, &info, &sources).expect("task");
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
    let newer = request(&original);
    original
        .pause(newer, row.task, row.control_version)
        .expect("post-backup intent");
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
    for stale in [old, newer] {
        assert_eq!(
            app.receipt(stale),
            Err(ProfileError::Storage(StoreFailure::WrongEpoch))
        );
        assert_eq!(
            app.create(stale, &info, &sources),
            Err(ProfileError::Storage(StoreFailure::WrongEpoch))
        );
    }
    eventually(|| {
        app.task_view(row.task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::Restore)
    });
    let blocked = request(&app);
    assert_eq!(
        app.select(blocked, row.task, row.control_version, &[file(2)]),
        Err(ProfileError::Storage(StoreFailure::RecoveryRequired))
    );
    assert_eq!(app.receipt(blocked), Ok(None));
    assert!(!restored.verify_restore(&Empty(None)).expect("incomplete"));
    assert!(
        restored
            .verify_restore(&Empty(Some(covered)))
            .expect("independent inventory")
    );
    assert_eq!(
        app.task_view(row.task).expect("visible").record.desired,
        Desired::Run
    );
    app.remove(request(&app), row.task, row.control_version)
        .expect("remove");
    eventually(|| app.task_view(row.task).expect("tombstone").record.released);
    assert_eq!(
        restored.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}
