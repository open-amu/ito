//! Kill the activating process with actual uncommitted WAL frames. Only the
//! previous history and a separately published backup may survive the cut.

mod v14;
mod v15;
mod v16;

use super::{epoch, existing_mode, fixtures, profile, restore_mode};
use crate::{
    Result, StoreError,
    open::{OpenMode, backup, file, schema, writer},
};
use rusqlite::{Connection, TransactionBehavior};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

pub(crate) const TARGET: &str = "ITO_SQLITE_INTERRUPTED_ACTIVATION";
#[cfg(windows)]
const NORMAL_EXIT: &str = "ITO_FIXTURE_NORMAL_EXIT";

fn activate_until_commit(path: &Path, mode: OpenMode) -> Result<()> {
    let source = file::read_only(path)?;
    let before = schema::preflight(&source, mode)?;
    schema::check_objects(&source, before)?;
    file::check_integrity(&source)?;
    if before < schema::CURRENT {
        backup::before_upgrade(&source, path, before)?;
    }
    drop(source);

    // Enter the private activation transaction directly so the test can
    // force cache spill without adding a hook to the production opener.
    let mut connection = file::write_connection(path)?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema::activate(&tx, mode, before)?;
    assert_eq!(schema::read_version(&tx, false)?, schema::CURRENT);
    if matches!(mode, OpenMode::Restore { .. }) {
        check_history(&tx, true)?;
    }
    tx.cache_flush()?;
    assert!(!tx.is_autocommit());
    assert!(fs::metadata(path.with_extension("db-wal"))?.len() > 32);
    wait_for_kill()
}

pub(crate) fn wait_for_kill() -> Result<()> {
    println!("\nACTIVATED");
    io::stdout().flush()?;
    let resumed = io::stdin().read_exact(&mut [0]);
    // Signal even an unexpected EOF before Drop can roll back the transaction.
    #[cfg(windows)]
    {
        println!("{NORMAL_EXIT}");
        io::stdout().flush()?;
    }
    resumed?;
    panic!("activation must not return");
}

#[test]
fn an_interrupted_replacement_keeps_the_displaced_wal_and_its_larger_epoch() -> Result<()> {
    use super::{create_mode, profile::Time};
    use crate::SqliteStore;
    const TEST: &str = "an_interrupted_replacement_keeps_the_displaced_wal_and_its_larger_epoch";
    if let Some(target) = env::var_os(TARGET) {
        let path = Path::new(&target);
        let original = writer(path, create_mode())?;
        backup(&original, &path.with_file_name("copy.db"))?;
        drop(original);
        let store = SqliteStore::restore(path, &path.with_file_name("copy.db"), None, Time(1))?;
        assert_eq!(store.history().epoch, epoch(12));
        store.authorize(ito_ports::acceptance::PrincipalId::new(31).expect("owner"))?;
        assert!(fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        return wait_for_kill();
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    let copy = path.with_file_name("copy.db");
    interrupt(&path, TEST)?;
    let original =
        ["", "-wal", "-shm"].map(|suffix| fs::read(path.with_extension(format!("db{suffix}"))));
    // Replay the exact cut after moving the main file but before moving
    // the first journal. No normal close has checkpointed the user's grant.
    let pending = path.with_extension("db.ito-old");
    fs::rename(&path, &pending)?;
    assert!(matches!(
        SqliteStore::open(&path, None, Time(1)),
        Err(StoreError::Missing)
    ));
    let restored = SqliteStore::restore(&path, &copy, None, Time(1))?;
    assert_eq!(restored.history().epoch, epoch(13));
    restored.close()?;
    assert!(!pending.exists());
    let retained = path.with_extension("db.before-13");
    for (bytes, suffix) in original.into_iter().zip(["", "-wal", "-shm"]) {
        assert_eq!(
            fs::read(path.with_extension(format!("db.before-13{suffix}")))?,
            bytes?
        );
    }
    let count = |path: &Path| -> Result<u64> {
        Ok(file::read_only(path)?.query_row(
            "SELECT count(*) FROM principals WHERE principal_id=31",
            [],
            |row| row.get(0),
        )?)
    };
    assert_eq!(count(&retained)?, 1);
    assert_eq!(count(&path)?, 0);
    let reopened = SqliteStore::open(&path, None, Time(1))?;
    assert_eq!(reopened.history(), restored.history());
    reopened.close()
}

#[test]
fn damage_after_publication_retains_both_databases_and_their_journals() -> Result<()> {
    use super::{create_mode, profile::Time};
    use crate::SqliteStore;
    const TEST: &str = "damage_after_publication_retains_both_databases_and_their_journals";
    if let Some(target) = env::var_os(TARGET) {
        let path = Path::new(&target);
        let original = writer(path, create_mode())?;
        backup(&original, &path.with_file_name("copy.db"))?;
        drop(original);
        let store = SqliteStore::restore(path, &path.with_file_name("copy.db"), None, Time(1))?;
        assert_eq!(store.history().epoch, epoch(12));
        // Replay the cut just before the final archive rename.
        fs::rename(
            path.with_extension("db.before-12"),
            path.with_extension("db.ito-old"),
        )?;
        fs::write(path.with_extension("db.ito-old-wal"), b"older log")?;
        return wait_for_kill();
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    interrupt(&path, TEST)?;
    let pending = path.with_extension("db.ito-old");
    let earlier = fs::read(&pending)?;
    fs::write(&path, b"damaged")?;
    fs::write(path.with_extension("db-wal"), b"newer log")?;
    fs::write(path.with_extension("db.ito-old-1"), b"occupied")?;
    fs::write(path.with_extension("db.ito-old-2-wal"), b"unrelated")?;
    let restored = SqliteStore::restore(&path, &path.with_file_name("copy.db"), None, Time(1))?;
    let installed = restored.history().epoch;
    assert_eq!(installed, epoch(13));
    restored.close()?;
    assert_eq!(fs::read(path.with_extension("db.ito-old-1"))?, b"occupied");
    assert_eq!(
        fs::read(path.with_extension("db.ito-old-2-wal"))?,
        b"unrelated"
    );
    assert_eq!(fs::read(path.with_extension("db.ito-old-3"))?, earlier);
    assert_eq!(
        fs::read(path.with_extension("db.ito-old-3-wal"))?,
        b"older log"
    );
    let suffix = format!("db.before-{}", installed.get());
    assert_eq!(fs::read(path.with_extension(&suffix))?, b"damaged");
    assert_eq!(
        fs::read(path.with_extension(format!("{suffix}-wal")))?,
        b"newer log"
    );
    assert!(!pending.try_exists()?);
    let reopened = SqliteStore::open(&path, Some(profile(7)), Time(1))?;
    assert_eq!(reopened.history(), restored.history());
    reopened.close()
}

fn interrupt(path: &Path, test: &str) -> Result<()> {
    interrupt_test(path, &format!("open::tests::interruption::{test}"))
}

pub(crate) fn interrupt_test(path: &Path, test: &str) -> Result<()> {
    let mut child = Command::new(env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env(TARGET, path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    // Child::wait closes its stdin. Keep ownership here until the child
    // has died so EOF cannot perform ordinary rollback through Drop.
    let _gate = child.stdin.take().expect("activation gate");
    let stdout = child.stdout.take().expect("child output");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || -> io::Result<()> {
        let mut lines = BufReader::new(stdout).lines();
        for line in lines.by_ref() {
            if line? == "ACTIVATED" {
                let _ = send.send(());
                break;
            }
        }
        #[cfg(windows)]
        for line in lines {
            assert_ne!(line?, NORMAL_EXIT, "activation resumed before termination");
        }
        Ok(())
    });
    let ready = receive.recv_timeout(Duration::from_secs(60));
    #[cfg(windows)]
    let live = child.try_wait();
    let killed = child.kill();
    let status = child.wait()?;
    reader.join().expect("activation observer")?;
    ready.expect("staged activation");
    killed?;
    assert!(!status.success());
    #[cfg(windows)]
    {
        assert!(live?.is_none(), "child left the activation barrier");
        assert_eq!(status.code(), Some(1), "expected forced termination");
        wait_for_reopen(path)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9));
    }
    Ok(())
}

// Windows can signal process exit before releasing SQLite's byte locks.
// Force a real read and retry only contention, never an integrity failure.
#[cfg(windows)]
fn wait_for_reopen(path: &Path) -> Result<()> {
    use rusqlite::ErrorCode;
    use std::time::Instant;

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let result = file::read_only(path).and_then(|db| {
            db.query_row("PRAGMA schema_version", [], |_| Ok(()))?;
            Ok(())
        });
        let busy = match &result {
            Err(StoreError::Busy) => true,
            Err(StoreError::Database(error)) => matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
            ),
            _ => false,
        };
        if !busy || Instant::now() >= deadline {
            return result;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn check_window(db: &Connection) -> Result<()> {
    file::check_integrity(db)?;
    let window: (u64, u64, u64) = db.query_row(
        "SELECT window_id, principal_id, store_epoch FROM request_windows",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    assert_eq!(window, (19, 3, 11));
    Ok(())
}

#[test]
fn a_killed_upgrade_keeps_v1_and_its_backup_intact_for_retry() -> Result<()> {
    if let Some(path) = env::var_os(TARGET) {
        return activate_until_commit(Path::new(&path), existing_mode());
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    drop(fixtures::v1_request_window(&path)?);
    interrupt(
        &path,
        "a_killed_upgrade_keeps_v1_and_its_backup_intact_for_retry",
    )?;

    let copy = path.with_file_name("state.db.before-v1.bak");
    let bytes = fs::read(&copy)?;
    for (old, isolated) in [(&path, false), (&copy, true)] {
        let db = file::read_only(old)?;
        assert_eq!(schema::read_version(&db, isolated)?, 1);
        schema::check_objects(&db, 1)?;
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='store_epochs'")?
                .exists([])?
        );
        check_window(&db)?;
    }
    let upgraded = writer(&path, existing_mode())?;
    assert_eq!(schema::read_version(&upgraded, false)?, schema::CURRENT);
    check_window(&upgraded)?;
    drop(upgraded);
    check_window(&writer(&path, existing_mode())?)?;
    assert_eq!(fs::read(&copy)?, bytes);
    let second = file::read_only(&path.with_file_name("state.db.before-v1-2.bak"))?;
    assert_eq!(schema::read_version(&second, true)?, 1);
    check_window(&second)
}

fn check_uncertain_create(db: &Connection) -> Result<()> {
    use ito_domain::{Attempt, Creation, Desired, TaskId};

    let task_id = TaskId::new((11 << 32) | 44).expect("removed task");
    let task = crate::projection::task(db, task_id)?.expect("existing task");
    assert_eq!(task.desired(), Desired::Removed);
    assert_eq!(
        task.creation(),
        Creation::Uncertain(Attempt::new(1).expect("attempt"))
    );
    assert_eq!(
        (task.control_version().get(), task.revision().get()),
        (2, 4)
    );
    assert!(!task.is_released());
    assert!(
        db.prepare(
            "SELECT 1 FROM claims c JOIN file_claims f USING(execution_id)
             JOIN inventories i USING(execution_id) JOIN events e USING(task_id)
             WHERE c.task_id=?1 AND c.output_id=5 AND f.ordinal=0
               AND i.attempt=1 AND i.status='pending' AND i.revision=4 AND i.claimed=0
               AND e.kind='remove' AND e.seq=18 AND e.creation='uncertain'
               AND (SELECT count(*) FROM receipts WHERE task_id=c.task_id AND seq IN (15,18))=2
               AND NOT EXISTS (SELECT 1 FROM bindings WHERE execution_id=c.execution_id)
               AND NOT EXISTS (SELECT 1 FROM evidence WHERE execution_id=c.execution_id)"
        )?
        .exists([task_id.get()])?
    );
    Ok(())
}

#[test]
fn a_killed_upgrade_preserves_the_v12_create_and_does_not_infer_an_exit() -> Result<()> {
    if let Some(path) = env::var_os(TARGET) {
        return activate_until_commit(Path::new(&path), existing_mode());
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    check_uncertain_create(&fixtures::v12_uncertain_create(&path)?)?;
    interrupt(
        &path,
        "a_killed_upgrade_preserves_the_v12_create_and_does_not_infer_an_exit",
    )?;
    let copy = path.with_file_name("state.db.before-v12.bak");
    let bytes = fs::read(&copy)?;
    for (old, isolated) in [(&path, false), (&copy, true)] {
        let db = file::read_only(old)?;
        assert_eq!(schema::read_version(&db, isolated)?, 12);
        schema::check_objects(&db, 12)?;
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='create_exits'")?
                .exists([])?
        );
        check_uncertain_create(&db)?;
    }
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert_eq!(schema::read_version(&db, false)?, schema::CURRENT);
        assert!(!db.prepare("SELECT 1 FROM create_exits")?.exists([])?);
        check_uncertain_create(&db)?;
    }
    assert_eq!(fs::read(&copy)?, bytes);
    let second = file::read_only(&path.with_file_name("state.db.before-v12-2.bak"))?;
    assert_eq!(schema::read_version(&second, true)?, 12);
    check_uncertain_create(&second)
}

fn check_history(db: &Connection, restored: bool) -> Result<()> {
    let (expected, count, watermark) = if restored { (12, 2, 13) } else { (11, 0, 11) };
    let consistent: bool = db.query_row(
        "SELECT m.store_epoch=?1 AND s.store_epoch=?1 AND b.store_epoch=?1
            AND b.verified=?2 AND c.high_water=?3
            AND (SELECT count(*) FROM claims)=2
            AND (SELECT count(*) FROM tasks WHERE frozen_after_restore=1)=?4
            AND (SELECT count(*) FROM events WHERE kind='restore_hold' AND frozen=1)=?4
            AND (SELECT active FROM principals WHERE principal_id=31)=?2
            AND (SELECT count(*) FROM store_epochs WHERE reason='restored')=?5
         FROM store_meta m, identity_sequence s, recovery_barrier b, event_cursor c",
        rusqlite::params![expected, !restored, watermark, count, restored],
        |row| row.get(0),
    )?;
    assert!(consistent);
    check_window(db)
}

#[test]
fn a_killed_restore_revokes_no_grants_until_the_new_epoch_commits() -> Result<()> {
    if let Some(path) = env::var_os(TARGET) {
        return activate_until_commit(Path::new(&path), restore_mode(12));
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    let copy = path.with_file_name("copy.db");
    drop(fixtures::v2_writer_history(&path)?);
    let source = writer(&path, existing_mode())?;
    source.execute("INSERT INTO principals VALUES (31, 1, 1)", [])?;
    backup(&source, &copy)?;
    interrupt(
        &copy,
        "a_killed_restore_revokes_no_grants_until_the_new_epoch_commits",
    )?;

    let isolated = file::read_only(&copy)?;
    assert_eq!(schema::read_version(&isolated, true)?, schema::CURRENT);
    check_history(&isolated, false)?;
    drop(isolated);
    assert!(matches!(
        writer(&copy, existing_mode()),
        Err(StoreError::WrongEpoch)
    ));
    check_history(&writer(&copy, restore_mode(12))?, true)?;
    assert!(matches!(
        writer(&copy, restore_mode(12)),
        Err(StoreError::WrongEpoch)
    ));
    let activated = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    check_history(&writer(&copy, activated)?, true)?;
    check_history(&source, false)
}
