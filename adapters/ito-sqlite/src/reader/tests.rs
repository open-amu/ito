//! Ordinary errors return the original reader. An unwinding operation prevents reuse.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::Barrier,
    thread,
};

use ito_ports::{
    clock::Clock,
    store::{ProfileId, StoreEpoch},
};

use super::Slot;
use crate::{OpenMode, Result, SqliteStore, StoreError, open, writer};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        1
    }
}

fn create(path: &Path) -> Result<SqliteStore> {
    let mode = OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("store epoch"),
    };
    SqliteStore::open(path, mode, FixedClock)
}

#[test]
fn an_unwinding_read_blocks_reuse_and_keeps_profile_ownership_until_shutdown() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = create(&path)?;
    let failed = catch_unwind(AssertUnwindSafe(|| {
        store.read::<()>(|_| panic!("interrupt read"))
    }));
    assert!(failed.is_err());
    assert!(matches!(
        store.backup(&directory.path().join("copy.db")),
        Err(StoreError::Closed)
    ));
    assert!(matches!(store.read(|_| Ok(())), Err(StoreError::Closed)));
    assert!(matches!(writer::lock(&path), Err(StoreError::Busy)));
    assert!(matches!(store.close(), Err(StoreError::Closed)));
    drop(writer::lock(&path)?);
    Ok(())
}

#[test]
fn an_unwinding_backup_prevents_reuse_and_close_still_releases_both_readers() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = create(&path)?;
    let failed = catch_unwind(AssertUnwindSafe(|| {
        store
            .backup_reader
            .with::<()>(|_| panic!("interrupt backup"))
    }));
    assert!(failed.is_err());
    assert!(matches!(
        store.backup(&directory.path().join("copy.db")),
        Err(StoreError::Closed)
    ));
    assert!(matches!(writer::lock(&path), Err(StoreError::Busy)));
    assert!(matches!(store.close(), Err(StoreError::Closed)));
    drop(writer::lock(&path)?);
    Ok(())
}

#[test]
fn failed_publication_returns_the_original_read_only_connection() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = create(&path)?;
    // This setting belongs only to the current connection.
    store.backup_reader.with(|db| {
        assert!(db.is_autocommit());
        db.pragma_update(None, "cache_size", -321)?;
        Ok(())
    })?;
    store.read(|db| {
        assert_ne!(
            db.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0))?,
            -321
        );
        Ok(())
    })?;
    assert!(matches!(
        store.backup(&path),
        Err(StoreError::AlreadyExists)
    ));
    let copy = directory.path().join("copy.db");
    store.backup(&copy)?;
    assert!(copy.is_file());
    store.backup_reader.with(|db| {
        assert!(db.is_autocommit());
        assert!(db.query_row("PRAGMA query_only", [], |r| r.get::<_, bool>(0))?);
        assert_eq!(
            db.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0))?,
            -321
        );
        Ok(())
    })?;
    store.close()
}

#[test]
#[cfg(unix)]
fn backup_keeps_the_open_source_when_another_profile_takes_its_path() -> Result<()> {
    let root = crate::fixture::tempdir()?;
    let live = root.path().join("live");
    let moved = root.path().join("moved");
    let other = root.path().join("other");
    std::fs::create_dir(&live)?;
    std::fs::create_dir(&other)?;
    let store = create(&live.join("profile.db"))?;
    let replacement = OpenMode::Create {
        profile: ProfileId::new(9).expect("different profile"),
        epoch: store.history.epoch,
    };
    SqliteStore::open(&other.join("profile.db"), replacement, FixedClock)?.close()?;

    let copy = root.path().join("copy.db");
    std::fs::rename(&live, &moved)?;
    std::fs::rename(&other, &live)?;
    let result = store.backup(&copy);
    std::fs::rename(&live, &other)?;
    std::fs::rename(&moved, &live)?;
    result?;
    let restored = SqliteStore::restore(
        &root.path().join("restored.db"),
        &copy,
        Some(store.history.profile),
        FixedClock,
    )?;
    assert_eq!(restored.history.profile, store.history.profile);
    restored.close()?;
    store.close()
}

#[test]
fn concurrent_backups_share_one_reader_and_never_replace_the_published_copy() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let store = create(&directory.path().join("profile.db"))?;
    let copy = directory.path().join("copy.db");
    let start = Barrier::new(4);
    thread::scope(|scope| {
        let backups = std::array::from_fn::<_, 4, _>(|_| {
            scope.spawn(|| {
                start.wait();
                store.backup(&copy)
            })
        });
        let mut published = 0;
        for backup in backups {
            match backup.join().expect("backup worker") {
                Ok(()) => published += 1,
                Err(StoreError::AlreadyExists) => {}
                Err(error) => panic!("backup failed: {error}"),
            }
        }
        assert_eq!(published, 1);
    });
    let restored = SqliteStore::open(
        &copy,
        OpenMode::Restore {
            profile: ProfileId::new(1).expect("profile"),
            previous: StoreEpoch::new(2).expect("backup epoch"),
            epoch: StoreEpoch::new(3).expect("new epoch"),
        },
        FixedClock,
    )?;
    restored.close()?;
    store.close()
}

#[test]
fn concurrent_close_drains_an_unlocked_backup_before_releasing_the_profile() -> Result<()> {
    drain(true)
}

#[test]
fn concurrent_close_drains_the_ordinary_reader_after_the_backup_reader() -> Result<()> {
    drain(false)
}

fn drain(backup: bool) -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let copy = directory.path().join("copy.db");
    let store = create(&path)?;
    thread::scope(|scope| -> Result<()> {
        let reader = if backup {
            &store.backup_reader
        } else {
            &store.reader
        };
        let closes = reader.with(|db| {
            let slot = reader.slot.try_lock().expect("handoff mutex is free");
            assert!(matches!(*slot, Slot::InUse));
            let closes = [scope.spawn(|| store.close()), scope.spawn(|| store.close())];
            let slot = reader
                .changed
                .wait_while(slot, |s| matches!(s, Slot::InUse))
                .expect("close marked the reader unavailable");
            assert!(matches!(*slot, Slot::Closing));
            drop(slot);
            if backup {
                assert!(matches!(
                    *store.reader.slot.lock().expect("reader"),
                    Slot::Ready(_)
                ));
            } else {
                assert!(matches!(
                    *store.backup_reader.slot.lock().expect("backup"),
                    Slot::Closed
                ));
            }

            assert!(closes.iter().all(|closing| !closing.is_finished()));
            assert!(matches!(writer::lock(&path), Err(StoreError::Busy)));
            assert!(matches!(store.backup(&copy), Err(StoreError::Closed)));
            assert!(matches!(reader.with(|_| Ok(())), Err(StoreError::Closed)));
            if backup {
                open::backup(db, &copy)?;
            } else {
                db.execute_batch("SELECT 1")?;
            }
            Ok(closes)
        })?;
        for closing in closes {
            closing.join().expect("close worker")?;
            drop(writer::lock(&path)?);
        }
        Ok(())
    })?;
    assert_eq!(copy.is_file(), backup);
    assert!(matches!(store.read(|_| Ok(())), Err(StoreError::Closed)));
    store.close()
}
