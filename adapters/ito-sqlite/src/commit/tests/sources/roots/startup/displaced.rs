//! Claims newer than the backup must be checked independently of damage
//! elsewhere. A damaged original never supplies a restore inventory.

use super::*;
use std::{fs, path::Path};

#[test]
fn an_unrelated_missing_table_cannot_hide_a_later_claim() -> Result<()> {
    omitted(|path| {
        Connection::open(path)?.execute_batch("DROP TABLE writer_build")?;
        Ok(())
    })
}

#[test]
fn an_unreadable_owner_page_cannot_hide_a_later_claim() -> Result<()> {
    omitted(|path| {
        let offset: usize = Connection::open(path)?.query_row(
            "SELECT (rootpage-1)*page_size FROM sqlite_schema, pragma_page_size
             WHERE name='store_meta'",
            [],
            |row| row.get(0),
        )?;
        let mut bytes = fs::read(path)?;
        bytes[offset] = 0;
        fs::write(path, bytes)?;
        Ok(())
    })
}

#[test]
fn a_lost_application_marker_cannot_hide_a_later_claim() -> Result<()> {
    omitted(|path| {
        Connection::open(path)?.pragma_update(None, "application_id", 0)?;
        Ok(())
    })
}

#[test]
fn an_unknown_journal_version_cannot_hide_a_readable_main_claim() -> Result<()> {
    omitted(|path| {
        let wal = [
            0x377f0683_u32,
            3007001,
            4096,
            0,
            0,
            0,
            0x1604e6da,
            0xbcddce95,
            0,
        ]
        .map(u32::to_be_bytes);
        fs::write(path.with_extension("db-wal"), &wal.as_flattened()[..33])?;
        Ok(())
    })
}

#[test]
fn a_truncated_main_preserves_a_later_claim_readable_only_from_the_journal() -> Result<()> {
    omitted(|path| {
        let journal = path.with_extension("db-wal");
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA wal_autocheckpoint=0; VACUUM")?;
        let wal = fs::read(&journal)?;
        drop(db);
        fs::write(path, b"damaged")?;
        fs::write(journal, wal)?;
        Ok(())
    })
}

fn omitted(damage: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store.backup(&backup)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("later group");
    finish(&store, &lock)?;
    Connection::open(&path)?.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    damage(&path)?;
    let original = fs::read(&path)?;
    let life = path.with_extension("db.ito-life");
    let before = fs::read(&life)?;
    let journal = path.with_extension("db-wal");
    let wal = journal.exists().then(|| fs::read(&journal)).transpose()?;
    assert!(matches!(
        ProcessLock::restore(&path, &backup, downloads(&[]), FixedClock),
        Err(StoreError::Unauthorized)
    ));
    assert_eq!(fs::read(&life)?, before);
    assert_eq!(fs::read(&path)?, original);
    if let Some(expected) = &wal {
        assert_eq!(fs::read(journal)?, *expected);
    }
    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(restored.history().epoch.get(), 3);
    assert_eq!(fs::read(path.with_extension("db.before-3"))?, original);
    if let Some(expected) = wal {
        assert_eq!(fs::read(path.with_extension("db.before-3-wal"))?, expected);
    }
    assert!(guard.restore_inventory(restored.history())?.is_none());
    restored.close()?;
    guard.cancel_startup()
}
