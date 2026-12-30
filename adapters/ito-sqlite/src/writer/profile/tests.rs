//! Duplicating the open description models a child that has not execed
//! yet. Closing either alias must respect the acquiring process's lifetime.

use super::{ProfileLock, lock};
use crate::{OpenMode, Result, SqliteStore, StoreError, open, reader::Reader};
use ito_ports::{
    clock::Clock,
    store::{ProfileId, StoreEpoch},
};
use rusqlite::Connection;
use std::panic::{AssertUnwindSafe, catch_unwind};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        1
    }
}

#[test]
fn a_lingering_descriptor_does_not_delay_reopening_after_profile_close() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let create = OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("store epoch"),
    };
    let store = SqliteStore::open(&path, create, FixedClock)?;
    let mode = OpenMode::Existing {
        profile: store.history.profile,
        epoch: store.history.epoch,
    };
    store.close()?;
    let owner = lock(&path)?;
    let inherited = owner.file.try_clone()?;
    let reader = Reader::new(open::reader(&path)?, owner.into());
    let reopen = || SqliteStore::open(&path, mode, FixedClock);
    assert!(matches!(reopen(), Err(StoreError::Busy)));
    reader.close()?;
    let next = reopen()?;
    drop(inherited);
    assert!(matches!(reopen(), Err(StoreError::Busy)));
    next.close()?;
    reopen()?.close()
}

#[test]
fn dropping_an_inherited_guard_never_unlocks_the_parent() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let owner = lock(&path)?;
    // A distinct process identity exercises the child branch without
    // invoking fork or running Rust in a multithreaded post-fork child.
    let inherited = ProfileLock {
        file: owner.file.try_clone()?,
        owner_pid: 0,
        #[cfg(windows)]
        _directory: open::Directory::open(&path)?,
    };
    drop(inherited);
    assert!(matches!(lock(&path), Err(StoreError::Busy)));
    drop(owner);
    drop(lock(&path)?);
    Ok(())
}

#[test]
fn a_poisoned_reader_keeps_ownership_until_close_despite_a_live_alias() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let owner = lock(&path)?;
    let inherited = owner.file.try_clone()?;
    let reader = Reader::new(Connection::open_in_memory()?, owner.into());
    let failed = catch_unwind(AssertUnwindSafe(|| {
        reader.with::<()>(|_| panic!("interrupted read"))
    }));
    assert!(failed.is_err());
    assert!(matches!(lock(&path), Err(StoreError::Busy)));
    assert!(matches!(reader.close(), Err(StoreError::Closed)));
    let next = lock(&path)?;
    drop(inherited);
    assert!(matches!(lock(&path), Err(StoreError::Busy)));
    drop(next);
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_missing_profiles_never_lock_a_speculative_short_name() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("ORIGIN~1.DB");
    let profile = ProfileId::new(1).expect("profile");
    let store_epoch = StoreEpoch::new(2).expect("store epoch");
    for mode in [
        OpenMode::Existing {
            profile,
            epoch: store_epoch,
        },
        OpenMode::Restore {
            profile,
            previous: StoreEpoch::new(1).expect("previous epoch"),
            epoch: store_epoch,
        },
    ] {
        assert!(matches!(
            SqliteStore::open(&path, mode, FixedClock),
            Err(StoreError::Missing)
        ));
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
    }
    Ok(())
}
