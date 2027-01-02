//! A missing registration must leave the former owner and the only
//! independent restore inventory available for a corrected opening.

mod displaced;

use super::*;
use crate::{ProcessLock, Registration};
use ito_ports::shutdown::ShutdownStore;
use std::time::Duration;

fn finish(store: &SqliteStore, lock: &ProcessLock) -> Result<()> {
    assert_eq!(
        store.finish_shutdown(store.history(), Duration::from_secs(10)),
        Ok(true)
    );
    lock.close()
}

fn downloads(roots: &[FileIdentity]) -> Registration<'_> {
    Registration::Downloads {
        expected: Some(ProfileId::new(1).expect("profile")),
        roots,
    }
}

#[test]
fn missing_a_claimed_root_cannot_consume_the_clean_handoff() -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("original group");
    finish(&store, &lock)?;
    let owner = std::fs::read(path.with_extension("db.ito-life"))?;
    for _ in 0..2 {
        assert!(matches!(
            ProcessLock::open(&path, downloads(&[]), FixedClock),
            Err(StoreError::Unauthorized)
        ));
    }
    assert_eq!(std::fs::read(path.with_extension("db.ito-life"))?, owner);
    let (next, next_lock) = ProcessLock::open(&path, downloads(&[root()]), FixedClock)?;
    assert!(next.previously_clean());
    assert_eq!(next.history(), store.history());
    assert_acceptance(&open::reader(&path)?, 1);
    finish(&next, &next_lock)
}

#[test]
fn a_claim_created_after_backup_still_vetoes_replacement() -> Result<()> {
    replacement(false, false)
}

#[test]
fn a_lost_claim_cannot_hide_a_second_root_during_restore() -> Result<()> {
    damaged_claim("DELETE FROM claims WHERE task_id=?1")
}

#[test]
fn an_inactive_claim_cannot_hide_a_second_root_during_restore() -> Result<()> {
    damaged_claim("UPDATE executions SET active=0 WHERE task_id=?1")
}

fn damaged_claim(damage: &str) -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store.backup(&backup)?;
    let first = store
        .commit_files(request.clone(), plan.clone(), manifest(), None)
        .expect("first group");
    let other = FileIdentity::new(u128::MAX).expect("second root");
    second_claim(&store, request, &plan, other);
    finish(&store, &lock)?;
    assert_eq!(
        Connection::open(&path)?.execute(damage, [first.task.get()])?,
        1
    );
    let original = std::fs::read(&path)?;
    let owner = std::fs::read(path.with_extension("db.ito-life"))?;
    let both = [root(), other];
    assert!(matches!(
        ProcessLock::open(&path, downloads(&both), FixedClock),
        Err(StoreError::Corrupt)
    ));
    let refused = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)
        .map(drop)
        .expect_err("the second root was omitted");
    assert!(matches!(refused, StoreError::Unauthorized));
    assert_eq!(std::fs::read(&path)?, original);
    assert_eq!(std::fs::read(path.with_extension("db.ito-life"))?, owner);
    assert!(!path.with_extension("db.ito-old").exists());
    assert!(!path.with_extension("db.before-3").exists());

    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&both), FixedClock)?;
    assert_eq!(std::fs::read(path.with_extension("db.before-3"))?, original);
    assert!(guard.restore_inventory(restored.history())?.is_none());
    restored.close()?;
    guard.cancel_startup()
}

#[test]
fn a_claim_released_since_backup_still_needs_the_original_root() -> Result<()> {
    replacement(true, true)
}

#[test]
fn a_later_released_group_cannot_be_omitted_from_the_restore_inventory() -> Result<()> {
    replacement(false, true)
}

fn replacement(in_backup: bool, released: bool) -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    if !in_backup {
        store.backup(&backup)?;
    }
    let receipt = store
        .commit_files(request.clone(), plan.clone(), manifest(), None)
        .expect("group");
    if in_backup {
        store.backup(&backup)?;
    }
    if released {
        release(&store, request, &plan, receipt)?;
    }
    let covered: bool = store.read(|db| {
        Ok(
            db.query_row("SELECT mark IS NOT NULL FROM process_lock", [], |row| {
                row.get(0)
            })?,
        )
    })?;
    finish(&store, &lock)?;
    let life = path.with_extension("db.ito-life");
    let before = std::fs::read(&life)?;
    let saved = std::fs::read(&backup)?;
    if in_backup || !released || covered {
        assert!(matches!(
            ProcessLock::restore(&path, &backup, downloads(&[]), FixedClock),
            Err(StoreError::Unauthorized)
        ));
        assert_eq!(std::fs::read(&life)?, before);
        let original = open::reader(&path)?;
        assert!(crate::shutdown::clean_at_watermark(&original)?);
        crate::authority::check_history(&original, store.history())?;
        assert!(!path.with_extension("db.ito-old").exists());
        assert!(!path.with_extension("db.before-3").exists());
    }
    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(std::fs::read(&backup)?, saved);
    assert_eq!(restored.history().epoch.get(), 3);
    let review = guard.restore_inventory(restored.history())?;
    assert_eq!(review.is_some(), covered);
    if let Some(original) = review {
        assert_eq!(original.containers.len(), 1);
        assert_eq!(original.containers[0].1.root, root());
        assert_eq!(original.additional.contains(&receipt.task), !in_backup);
    }
    restored.close()?;
    guard.cancel_startup()
}

#[test]
fn a_damaged_original_can_be_preserved_but_cannot_supply_a_survey() -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("group");
    store.backup(&backup)?;
    finish(&store, &lock)?;
    std::fs::write(&path, b"damaged")?;
    assert!(matches!(
        ProcessLock::restore(&path, &backup, downloads(&[]), FixedClock),
        Err(StoreError::Unauthorized)
    ));
    assert_eq!(std::fs::read(&path)?, b"damaged");
    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(
        std::fs::read(path.with_extension("db.before-3"))?,
        b"damaged"
    );
    assert!(guard.restore_inventory(restored.history())?.is_none());
    restored.close()?;
    guard.cancel_startup()?;
    Ok(())
}

#[test]
fn an_unreadable_manifest_cannot_erase_a_later_displaced_epoch() -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("group");
    store.backup(&backup)?;
    finish(&store, &lock)?;
    let (first, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(first.history().epoch.get(), 3);
    first.close()?;
    guard.cancel_startup()?;
    let db = Connection::open(&path)?;
    let offset: usize = db.query_row(
        "SELECT (rootpage-1)*page_size FROM sqlite_schema, pragma_page_size
         WHERE name='file_manifests'",
        [],
        |row| row.get(0),
    )?;
    drop(db);
    let mut bytes = std::fs::read(&path)?;
    bytes[offset] = 0;
    std::fs::write(&path, &bytes)?;
    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(restored.history().epoch.get(), 4);
    assert_eq!(std::fs::read(path.with_extension("db.before-4"))?, bytes);
    assert!(guard.restore_inventory(restored.history())?.is_none());
    restored.close()?;
    guard.cancel_startup()
}

#[test]
fn a_damaged_epoch_cannot_obscure_an_original_claim() -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store.backup(&backup)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("later group");
    finish(&store, &lock)?;
    Connection::open(&path)?.execute("UPDATE store_meta SET store_epoch=?1", [i32::MAX])?;
    assert!(matches!(
        ProcessLock::restore(&path, &backup, downloads(&[]), FixedClock),
        Err(StoreError::Unauthorized)
    ));
    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(restored.history().epoch.get(), 3);
    assert!(guard.restore_inventory(restored.history())?.is_none());
    restored.close()?;
    guard.cancel_startup()
}

#[test]
fn a_pending_original_keeps_its_claims_during_a_restore_retry() -> Result<()> {
    let (directory, _, request, plan) = example();
    let path = directory.path().join("profile.db");
    let pending = path.with_extension("db.ito-old");
    let backup = directory.path().join("backup.db");
    let (store, lock) = ProcessLock::open(&path, None, FixedClock)?;
    store.backup(&backup)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("later group");
    finish(&store, &lock)?;
    std::fs::rename(&path, &pending)?;
    let original = std::fs::read(&pending)?;
    assert!(matches!(
        ProcessLock::restore(&path, &backup, downloads(&[]), FixedClock),
        Err(StoreError::Unauthorized)
    ));
    assert!(!path.exists());
    assert_eq!(std::fs::read(&pending)?, original);
    let (restored, guard) = ProcessLock::restore(&path, &backup, downloads(&[root()]), FixedClock)?;
    assert_eq!(std::fs::read(path.with_extension("db.before-3"))?, original);
    assert!(guard.restore_inventory(restored.history())?.is_none());
    restored.close()?;
    guard.cancel_startup()
}
