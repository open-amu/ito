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
        drop(db);
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::Corrupt)
        ));
    }
    Ok(())
}
