//! A stalled database owner cannot produce a late clean marker after a
//! timeout. Only a subsequent explicit retry may release the profile lock.

use std::{sync::mpsc, thread, time::Duration};

use ito_ports::{
    clock::Clock,
    shutdown::ShutdownStore,
    store::{ProfileId, StoreEpoch, StoreFailure},
};
use rusqlite::Connection;

use crate::{OpenMode, Result, SqliteStore, StoreError, writer};

struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> u64 {
        1
    }
}

fn create() -> OpenMode {
    OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("epoch"),
    }
}

#[derive(Clone, Copy)]
enum Owner {
    Reader,
    Backup,
    Writer,
}

fn blocked(owner: Owner) -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    let observer = Connection::open(&path)?;
    let clean = || -> rusqlite::Result<bool> {
        observer.query_row("SELECT clean FROM shutdown_marker", [], |row| row.get(0))
    };
    thread::scope(|threads| -> Result<()> {
        let (started, entered) = mpsc::sync_channel(1);
        let (resume, wait) = mpsc::sync_channel(1);
        let hold = move |_: &Connection| {
            started.send(()).expect("entered");
            let _ = wait.recv();
            Ok(())
        };
        let borrowed = &store;
        let operation = threads.spawn(move || match owner {
            Owner::Writer => borrowed.writer.transact(hold),
            Owner::Reader => borrowed.read(hold),
            Owner::Backup => borrowed.backup_reader.with(|db| hold(db)),
        });
        entered.recv().expect("active owner");
        assert_eq!(
            store.finish_shutdown(store.history, Duration::from_millis(10)),
            Ok(false)
        );
        assert!(matches!(store.writer.check_open(), Err(StoreError::Closed)));
        assert!(matches!(writer::lock(&path), Err(StoreError::Busy)));
        assert!(!clean()?);
        resume.send(()).expect("release");
        operation.join().expect("owner")?;
        assert!(!clean()?);
        Ok(())
    })?;
    assert_eq!(
        store.finish_shutdown(store.history, Duration::from_secs(5)),
        Ok(true)
    );
    assert!(clean()?);
    drop(writer::lock(&path)?);
    Ok(())
}

#[test]
fn a_blocked_writer_leaves_the_marker_dirty_until_explicit_retry() -> Result<()> {
    blocked(Owner::Writer)
}

#[test]
fn an_active_reader_keeps_the_profile_owned_until_explicit_retry() -> Result<()> {
    blocked(Owner::Reader)
}

#[test]
fn an_active_backup_keeps_the_profile_owned_until_explicit_retry() -> Result<()> {
    blocked(Owner::Backup)
}

#[test]
fn a_lost_final_commit_reply_can_be_retried_at_the_same_watermark() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    let history = store.history;
    assert_eq!(store.finish_shutdown(history, Duration::ZERO), Ok(false));
    let mut injector = writer::WriteConnection::new(Connection::open(&path)?)?;
    let result = injector.transaction(
        |db| super::certify(db, history),
        |tx| {
            tx.commit()?;
            Err(rusqlite::Error::InvalidQuery)
        },
    );
    assert_eq!(
        result.map_err(StoreFailure::from),
        Err(StoreFailure::OutcomeUnknown)
    );
    drop(injector);
    assert!(matches!(writer::lock(&path), Err(StoreError::Busy)));
    assert_eq!(
        store.finish_shutdown(history, Duration::from_secs(5)),
        Ok(true)
    );
    let mode = OpenMode::Existing {
        profile: history.profile,
        epoch: history.epoch,
    };
    let reopened = SqliteStore::open(&path, mode, FixedClock)?;
    assert!(reopened.previously_clean());
    reopened.close()
}

#[test]
fn retry_cannot_certify_missing_or_inconsistent_watermarks() -> Result<()> {
    for damage in [
        "DELETE FROM shutdown_marker",
        "UPDATE shutdown_marker SET clean=1, high_water=1",
        "UPDATE shutdown_marker SET clean=1; UPDATE event_cursor SET high_water=1",
        "UPDATE shutdown_marker SET high_water=1",
        "CREATE TRIGGER ignore_marker BEFORE UPDATE ON shutdown_marker
         BEGIN SELECT RAISE(IGNORE); END",
    ] {
        let directory = crate::fixture::tempdir()?;
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, create(), FixedClock)?;
        Connection::open(&path)?.execute_batch(damage)?;
        assert_eq!(
            store.finish_shutdown(store.history, Duration::from_secs(5)),
            Err(StoreFailure::Corrupt),
            "{damage}"
        );
        assert!(matches!(writer::lock(&path), Err(StoreError::Busy)));
    }
    Ok(())
}

#[test]
fn missing_or_inconsistent_markers_fail_before_activation() -> Result<()> {
    for damage in [
        "DELETE FROM shutdown_marker",
        "UPDATE shutdown_marker SET high_water=1",
        "UPDATE shutdown_marker SET clean=1; UPDATE event_cursor SET high_water=1",
    ] {
        let directory = crate::fixture::tempdir()?;
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, create(), FixedClock)?;
        store.close()?;
        let mut corrupt = Connection::open(&path)?;
        corrupt.execute_batch(damage)?;
        let tx = corrupt.transaction()?;
        assert!(matches!(super::begin(&tx), Err(StoreError::Corrupt)));
    }
    Ok(())
}
