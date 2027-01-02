//! Opening must recover the saved history without minting a replacement.
//! Only restore installs another epoch and preserves the displaced database.

use super::{create_mode, epoch, profile};
use crate::{Result, SqliteStore, StoreError, open::writer};
use ito_ports::clock::Clock;

pub(super) struct Time(pub(super) u64);

impl Clock for Time {
    fn now(&self) -> u64 {
        self.0
    }
}

const START: u64 = 1_767_225_600;

#[test]
fn downloads_can_upgrade_a_pre_manifest_database_only_without_claims() -> Result<()> {
    use crate::{ProcessLock, Registration};
    let dir = crate::fixture::tempdir()?;
    let registration = Registration::Downloads {
        expected: Some(profile(7)),
        roots: &[],
    };
    let path = dir.path().join("older.db");
    super::fixtures::v1_request_window(&path)?;
    let (store, lock) = ProcessLock::open(&path, registration, Time(START))?;
    assert_eq!(store.history().epoch, epoch(11));
    store.close()?;
    lock.cancel_startup()?;
    let claimed = dir.path().join("claimed.db");
    super::fixtures::v4_accepted_creation(&claimed)?;
    assert!(matches!(
        ProcessLock::open(&claimed, registration, Time(START)),
        Err(StoreError::InvalidPlan)
    ));
    assert!(!dir.path().join("claimed.db.before-v4.bak").exists());
    Ok(())
}

#[test]
fn discovery_never_creates_or_opens_a_different_profile() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let another = dir.path().join("other.db");
    assert!(matches!(
        SqliteStore::open(&path, None, Time(START)),
        Err(StoreError::Missing)
    ));
    assert!(!path.exists());
    let store = SqliteStore::create(&path, Time(START))?;
    let original = store.history();
    let other = SqliteStore::create(&another, Time(START))?;
    let wrong = other.history().profile;
    assert_ne!(original.profile, wrong);
    other.close()?;
    assert!(matches!(
        SqliteStore::open(&path, None, Time(START)),
        Err(StoreError::Busy)
    ));
    store.close()?;
    assert!(matches!(
        SqliteStore::create(&path, Time(START)),
        Err(StoreError::AlreadyExists)
    ));
    assert!(matches!(
        SqliteStore::open(&path, Some(wrong), Time(START)),
        Err(StoreError::WrongProfile)
    ));
    for expected in [None, Some(original.profile)] {
        let store = SqliteStore::open(&path, expected, Time(START))?;
        assert_eq!(store.history(), original);
        store.close()?;
    }
    Ok(())
}

#[test]
fn restoring_the_same_backup_advances_past_the_clock_and_each_displaced_history() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let copy = dir.path().join("copy.db");
    let original = SqliteStore::open(&path, create_mode(), Time(START))?;
    original.backup(&copy)?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(START)),
        Err(StoreError::Busy)
    ));
    original.close()?;
    assert!(matches!(
        SqliteStore::open(&copy, None, Time(START)),
        Err(StoreError::WrongEpoch)
    ));
    assert!(matches!(
        SqliteStore::restore(&path, &copy, Some(profile(8)), Time(START)),
        Err(StoreError::WrongProfile)
    ));
    let before = SqliteStore::open(&path, None, Time(START))?;
    assert_eq!(before.history(), original.history());
    before.close()?;
    for (seconds, expected) in [
        (0, 12),
        (60 * 100 + 59, 101),
        (60 * 100 + 59, 102),
        (1, 103),
    ] {
        let old = SqliteStore::open(&path, None, Time(START + seconds))?;
        let old_history = old.history();
        old.close()?;
        let restored = SqliteStore::restore(&path, &copy, None, Time(START + seconds))?;
        assert_eq!(restored.history().profile, profile(7));
        assert_eq!(restored.history().epoch, epoch(expected));
        restored.close()?;
        let reopened = SqliteStore::open(&path, Some(profile(7)), Time(START + seconds))?;
        assert_eq!(reopened.history(), restored.history());
        reopened.close()?;
        let retained = path.with_extension(format!("db.before-{expected}"));
        let retained = SqliteStore::open(&retained, None, Time(START))?;
        assert_eq!(retained.history(), old_history);
        retained.close()?;
    }
    let vacant = dir.path().join("missing.db");
    let restored = SqliteStore::restore(&vacant, &copy, None, Time(START))?;
    assert_eq!(restored.history().epoch, epoch(12));
    restored.close()
}

#[test]
fn an_interrupted_restore_cannot_be_claimed_by_create() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let pending = path.with_extension("db.ito-old");
    drop(writer(&pending, create_mode())?);
    assert!(matches!(
        SqliteStore::create(&path, Time(START)),
        Err(StoreError::AlreadyExists)
    ));
    assert!(!path.exists());
    assert!(pending.exists());
    Ok(())
}

#[test]
fn a_foreign_backup_or_exhausted_epoch_never_displaces_the_active_database() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let other = dir.path().join("other.db");
    let copy = dir.path().join("copy.db");
    let store = SqliteStore::open(&other, create_mode(), Time(START))?;
    store.backup(&copy)?;
    store.close()?;
    drop(writer(
        &path,
        crate::OpenMode::Create {
            profile: profile(9),
            epoch: epoch(13),
        },
    )?);
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(START)),
        Err(StoreError::WrongProfile)
    ));
    assert!(matches!(
        SqliteStore::restore(&other, &copy, None, Time(u64::MAX)),
        Err(StoreError::OutOfRange)
    ));
    for (target, expected) in [(&path, 13), (&other, 11)] {
        let unchanged = SqliteStore::open(target, None, Time(START))?;
        assert_eq!(unchanged.history().epoch, epoch(expected));
        unchanged.close()?;
    }
    Ok(())
}
