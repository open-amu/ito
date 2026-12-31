//! A host may die after setting a limit and before delivering the answer.
//! Reopening must preserve that decision without granting access or creating a task.

use super::*;
use ito_contracts::Totals;
use std::io::Write;

const TEST: &str =
    "profile::faults::quota::a_kill_after_setting_or_clearing_a_limit_preserves_the_decision";

fn authority(db: &Database) -> (u64, bool, Option<u32>) {
    db.reader()
        .query_row(
            "SELECT authorization,active,maximum FROM principals LEFT JOIN claim_limits
             USING(principal_id) WHERE principal_id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("stored authority and limit")
}

#[test]
fn a_kill_after_setting_or_clearing_a_limit_preserves_the_decision() {
    let principal = PrincipalId::new(1).expect("principal");
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let options = ProfileOptions::new(Path::new(&database), Path::new(&root));
        let (host, maximum) = if env::var(CASE).expect("cut") == "0" {
            (ManagedProfile::create(options).expect("create"), Some(1))
        } else {
            (ManagedProfile::open(options).expect("reopen"), None)
        };
        host.set_task_limit(principal, maximum).expect("committed");
        println!("\n{}quota", owner::READY);
        std::io::stdout().flush().expect("barrier");
        crash::hold_until_killed();
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let info = torrent();
    let first = HostTaskId::from_bytes([1; 16]);
    let second = HostTaskId::from_bytes([2; 16]);
    let mut original = None;
    let mut next = None;
    for (cut, expected) in [(1, false, Some(1)), (3, true, None)]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            owner::kill_frame(&db.path(), root.path(), TEST, cut),
            "quota"
        );
        for attempt in 0..2 {
            let host = reopen(&db.path(), root.path());
            if attempt == 0 {
                assert_eq!(authority(&db), expected);
                assert_eq!(db.totals(), Totals::created(cut as u64));
            }
            let app = client(&host);
            let add = |key| app.add(key, &info, only(2).paused());
            let accepted = add(first).expect("first task");
            assert_eq!(*original.get_or_insert(accepted), accepted);
            assert_eq!(add(first), Ok(accepted));
            if expected.2.is_some() {
                assert_eq!(add(second), Err(StoreFailure::QuotaExceeded.into()));
                assert!(!root.path().join("test(1)").exists());
            } else {
                let another = add(second).expect("same refused key");
                assert_ne!(another.task, accepted.task);
                assert_eq!(*next.get_or_insert(another), another);
                assert!(root.path().join("test(1)/b").is_file());
            }
            assert_eq!(
                host.shutdown(Duration::from_secs(10)),
                Ok(ShutdownState::Clean)
            );
            assert_eq!(db.totals(), Totals::created(cut as u64 + 1));
            assert!(root.path().join("test/b").is_file());
        }
    }
}

#[test]
fn restore_keeps_the_backed_up_limit_and_replays_only_the_backed_up_task() {
    let db = ManagedDir::new().expect("database");
    let output = ManagedDir::new().expect("root");
    let root = output.path();
    let backup = db.path().join("backup.db");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root);
    let host = ManagedProfile::create(options.clone()).expect("create");
    let app = client(&host);
    let principal = app.scope().principal;
    let torrent = torrent();
    let paused = only(2).paused();
    let original = host_id();
    let later = host_id();
    host.set_task_limit(principal, Some(1)).expect("one claim");
    let first = app.add(original, &torrent, paused.clone()).expect("first");
    host.backup(&backup).expect("one task and one slot");
    host.set_task_limit(principal, None).expect("lift limit");
    let displaced = app.add(later, &torrent, paused.clone()).expect("second");
    assert_ne!(first.task, displaced.task);
    assert!(root.join("test(1)/b").is_file());
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );

    let restored = ManagedProfile::restore(options, &backup).expect("restore");
    let current = restored.client(principal).expect("new grant");
    assert_ne!(current.scope().history(), app.scope().history());
    let before = current.task_view(first.task).expect("backed up").record;
    assert_eq!(current.add(original, &torrent, paused.clone()), Ok(first));
    assert_eq!(
        current.task_view(displaced.task).err(),
        Some(ProfileError::Missing)
    );
    for key in [later, host_id()] {
        assert_eq!(
            current.add(key, &torrent, paused.clone()),
            Err(StoreFailure::QuotaExceeded.into())
        );
    }
    assert_eq!(
        current.task_view(first.task).expect("retained").record,
        before
    );
    assert!(!root.join("test(2)").exists());
    assert_eq!(
        restored.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}
