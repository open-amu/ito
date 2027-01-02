//! Growing the envelope and bitmaps must preserve every v16 byte and guard.

use super::{Connection, Result, existing_mode, fixtures, writer};
use rusqlite::ErrorCode;
use rusqlite::types::Value;
use sha2::{Digest, Sha256};

fn snapshot(db: &Connection) -> Result<Vec<Vec<Value>>> {
    let mut snapshot = Vec::new();
    for sql in [
        "SELECT * FROM checkpoints ORDER BY execution_id,serial",
        "SELECT * FROM task_metainfo ORDER BY task_id",
        "SELECT name,sql FROM sqlite_schema WHERE type='trigger'
            AND tbl_name IN ('checkpoints','task_metainfo') ORDER BY name",
    ] {
        let mut statement = db.prepare(sql)?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            snapshot.push(
                (0..columns)
                    .map(|index| row.get(index))
                    .collect::<rusqlite::Result<_>>()?,
            );
        }
    }
    Ok(snapshot)
}

#[test]
fn the_rebuilt_tables_preserve_the_partial_seal_supplied_bytes_and_all_old_guards() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = super::file::local_path(&dir.path().join("profile.db"))?;
    let before = {
        let db = fixtures::v16_retired(&path)?;
        let digest: [u8; 32] = Sha256::digest([1_u8, 2]).into();
        assert_eq!(
            db.execute(
                "UPDATE task_metainfo SET origin='supplied',v1=zeroblob(20),
                digest=?1,envelope=X'0102' WHERE task_id=((11<<32)|42)",
                [digest]
            )?,
            1
        );
        snapshot(&db)?
    };
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert_eq!(snapshot(&db)?, before);
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        refused(db.execute("DELETE FROM checkpoints WHERE binding_id=20", []));
        refused(db.execute("DELETE FROM task_metainfo WHERE task_id=((11<<32)|42)", []));
    }
    let backup = super::file::read_only(&path.with_file_name("profile.db.before-v16.bak"))?;
    assert_eq!(snapshot(&backup)?, before);
    Ok(())
}

#[test]
fn a_failure_after_rebuilding_imports_restores_every_old_guard_and_retains_the_backup() -> Result<()>
{
    super::failed_upgrade("guard_piece_invalidation", "completion_invalidations")
}

fn refused(result: rusqlite::Result<usize>) {
    assert_eq!(
        result.expect_err("out of range").sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
}

#[test]
fn a_full_bitmap_requires_the_exact_piece_count_and_byte_width() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v16_retired(&path)?;
    let mut db = writer(&path, existing_mode())?;
    let tx = db.transaction()?;
    let update = |count, bytes| {
        tx.execute(
            "UPDATE checkpoints SET piece_count=?1,verified=zeroblob(?2) WHERE binding_id=19",
            [count, bytes],
        )
    };
    assert_eq!(update(2_097_152, 262_144)?, 1);
    refused(update(2_097_153, 262_145));
    refused(update(2_097_152, 262_143));
    refused(update(2_097_152, 262_145));
    refused(update(0, 0));
    tx.rollback()?;
    Ok(())
}

#[test]
fn the_supply_and_inventory_accept_the_same_last_envelope_byte() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v16_retired(&path)?;
    let mut db = writer(&path, existing_mode())?;
    // Exercise the SQL constraints without publishing synthetic hashes.
    let tx = db.transaction()?;
    let supply = |size| {
        tx.execute(
            "UPDATE task_metainfo SET origin='supplied',v1=zeroblob(20),
                 digest=zeroblob(32),envelope=zeroblob(?1) WHERE task_id=((11<<32)|42)",
            [size],
        )
    };
    refused(supply(0));
    refused(supply(104_857_601));
    assert_eq!(supply(104_857_600)?, 1);
    assert!(
        tx.prepare("SELECT 1 FROM metainfo_inventory WHERE task_id=((11<<32)|42) AND complete=1")?
            .exists([])?
    );
    refused(supply(1));
    tx.rollback()?;
    Ok(())
}

#[test]
fn the_last_zero_based_invalidation_index_fits_but_the_piece_count_does_not() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let db = writer(&path, crate::open::tests::create_mode())?;
    // Isolate the table's absolute bound from the live trigger's tighter
    // bound on the particular inherited checkpoint.
    let sql: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE type='table' AND name='completion_invalidations'",
        [],
        |row| row.get(0),
    )?;
    let checks = Connection::open_in_memory()?;
    checks.execute_batch(
        "CREATE TABLE retirements(execution_id INTEGER PRIMARY KEY);
                          INSERT INTO retirements VALUES (1),(2),(3)",
    )?;
    checks.execute_batch(&sql)?;
    let insert = |execution, index| {
        checks.execute(
            "INSERT INTO completion_invalidations VALUES (?1,2,?1,?2)",
            [execution, index],
        )
    };
    assert_eq!(insert(1, 2_097_151)?, 1);
    refused(insert(2, 2_097_152));
    refused(insert(3, -1));
    Ok(())
}
