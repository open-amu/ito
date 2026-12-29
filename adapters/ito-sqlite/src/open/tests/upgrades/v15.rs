//! A v15 binding and an unanswered create remain protected even with a
//! surviving sidecar. An interrupted migration must retain that same history.

use super::{CURRENT, Connection, Result, StoreError, existing_mode, fixtures, writer};
use crate::{
    ProcessLock,
    open::{file, schema},
};
use ito_domain::{Creation, TaskId};
use ito_ports::recovery::RecoverySurvey;
use std::fs;

#[test]
fn a_v15_seal_and_unanswered_create_keep_claims_without_exit_proof() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("old.db"))?;
    fixtures::v15_unsettled(&path)?;
    fs::write(path.with_extension("db.ito-life"), [1; 40])?;
    for _ in 0..2 {
        let (store, guard) = ProcessLock::open(&path, None, super::super::profile::Time(150))?;
        store.read(|db| {
            assert_eq!(schema::read_version(db, false)?, CURRENT);
            assert_eq!(
                db.query_row("SELECT count(*) FROM claims", [], |r| r.get::<_, u32>(0))?,
                4
            );
            for suffix in [45, 47] {
                let task =
                    crate::projection::task(db, TaskId::new((11 << 32) | suffix).expect("id"))?
                        .expect("existing task");
                assert!(matches!(
                    (suffix, task.creation()),
                    (45, Creation::Bound(..)) | (47, Creation::Uncertain(_))
                ));
                assert!(
                    guard
                        .after_execution_exit(store.history(), task.execution())
                        .is_none()
                );
            }
            Ok(())
        })?;
        store.close()?;
        guard.cancel_startup()?;
    }
    let copy = file::read_only(&path.with_file_name("old.db.before-v15.bak"))?;
    assert_eq!(schema::read_version(&copy, true)?, 15);
    schema::check_objects(&copy, 15)
}

#[test]
fn new_databases_have_one_unmarked_row_and_reject_damage() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    for (name, damage) in [
        ("empty", "UPDATE process_lock SET mark=zeroblob(16)"),
        ("short", "UPDATE process_lock SET mark=x'01'"),
        ("extra", "INSERT INTO process_lock(singleton) VALUES(2)"),
        ("wrong", "UPDATE process_lock SET singleton=2"),
    ] {
        let path = dir.path().join(name);
        let db = writer(&path, super::super::create_mode())?;
        assert!(
            db.prepare("SELECT 1 FROM process_lock WHERE singleton=1 AND mark IS NULL")?
                .exists([])?
        );
        assert!(db.execute("DELETE FROM process_lock", []).is_err());
        assert!(db.execute(damage, []).is_err());
        drop(db);
        let db = Connection::open(&path)?;
        db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON;")?;
        db.execute(damage, [])?;
        assert!(matches!(
            schema::check_objects(&db, CURRENT),
            Err(StoreError::Corrupt)
        ));
        drop(db);
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::Corrupt)
        ));
    }
    Ok(())
}

#[test]
fn a_duplicate_or_unrelated_lock_and_a_text_mark_are_refused() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let db = writer(&dir.path().join("lock.db"), super::super::create_mode())?;
    let duplicate = "INSERT INTO process_lock(singleton) VALUES(1)";
    let text = "UPDATE process_lock SET mark='0123456789abcdef'";
    assert!(db.execute(duplicate, []).is_err());
    assert!(db.execute(text, []).is_err());
    // The CHECK and the foreign key must each reject a different owner.
    let wrong = "UPDATE process_lock SET singleton=2";
    db.execute_batch("PRAGMA foreign_keys=OFF")?;
    assert!(db.execute(wrong, []).is_err());
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA ignore_check_constraints=ON")?;
    assert!(db.execute(wrong, []).is_err());
    Ok(())
}

#[test]
fn a_damaged_v15_profile_cannot_seed_multiple_locks_during_activation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let mut db = fixtures::v15_unsettled(&dir.path().join("old.db"))?;
    // Damage the seed after preflight and let both rows reach the new table.
    schema::check_objects(&db, 15)?;
    db.execute_batch(
        "PRAGMA ignore_check_constraints=ON;
         INSERT INTO store_meta SELECT 2,profile_id,store_epoch FROM store_meta",
    )?;
    let tx = db.transaction()?;
    assert!(matches!(
        schema::activate(&tx, existing_mode(), 15),
        Err(StoreError::Corrupt)
    ));
    assert_eq!(schema::read_version(&tx, false)?, 15);
    Ok(())
}

#[test]
fn validation_rejects_missing_or_duplicate_lock_rows_and_text_marks() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let mut db = writer(&dir.path().join("lock.db"), super::super::create_mode())?;
    // The trigger, primary key and STRICT still apply with CHECK disabled.
    // Give the validator damaged rows without altering the main catalog.
    for invalid in [
        "DELETE FROM temp.process_lock",
        "INSERT INTO temp.process_lock SELECT * FROM main.process_lock",
        "UPDATE temp.process_lock SET mark='0123456789abcdef'",
    ] {
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TEMP TABLE process_lock AS SELECT * FROM main.process_lock")?;
        tx.execute(invalid, [])?;
        assert!(matches!(
            schema::check_objects(&tx, CURRENT),
            Err(StoreError::Corrupt)
        ));
    }
    Ok(())
}
