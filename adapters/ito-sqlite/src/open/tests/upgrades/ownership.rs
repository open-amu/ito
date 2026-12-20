//! Old output keys stay synthetic. Upgrade all E3 tables in one transaction
//! even when the last step fails after event and ownership schema changes.

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, StoreError};
use rusqlite::Connection;

#[test]
fn upgrading_v5_preserves_synthetic_claims_receipts_and_replay_position() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v5_accepted_creation(&path)?;
    drop(writer(&path, existing_mode())?);
    let db = writer(&path, existing_mode())?;
    let original = Connection::open(dir.path().join("state.db.before-v5.bak"))?;
    for (conn, expected) in [(&original, 5), (&db, CURRENT)] {
        let schema_version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        assert_eq!(schema_version, expected);
        let row: (u64, u64, u64) = conn.query_row(
            "SELECT c.output_id,r.request_id,e.seq FROM claims c JOIN receipts r USING(task_id)
             JOIN events e USING(task_id)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(row, (3, 5, 1));
    }
    let row: (u64, u64, u64, bool) = db.query_row(
        "SELECT high_water,retained_after,(SELECT count(*) FROM file_claims),
         (SELECT clean FROM shutdown_marker) FROM event_cursor",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(row, (1, 0, 0, false));
    Ok(())
}

#[test]
fn only_the_contiguous_event_suffix_is_replayable_after_an_upgrade() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?.execute_batch("DELETE FROM events WHERE seq IN (2,6)")?;
    let db = writer(&path, existing_mode())?;
    let (floor, retained): (u64, u64) = db.query_row(
        "SELECT retained_after,(SELECT count(*) FROM events WHERE seq<6) FROM event_cursor",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((floor, retained), (6, 4));
    Ok(())
}

#[test]
fn failure_in_the_last_v6_script_preserves_a_reopenable_v5_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v5_accepted_creation(&path)?
        .execute_batch("CREATE TABLE shutdown_marker(blocker INTEGER)")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let db = Connection::open(&path)?;
    let backup = Connection::open(dir.path().join("state.db.before-v5.bak"))?;
    for conn in [&db, &backup] {
        let row: (i32, u64, u64, u64) = conn.query_row(
            "SELECT user_version,(SELECT count(*) FROM receipts),
             (SELECT count(*) FROM sqlite_schema WHERE name='file_manifests'),
             (SELECT count(*) FROM pragma_table_info('events') WHERE name='recorded_at')
             FROM pragma_user_version",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(row, (5, 1, 0, 0));
    }
    db.execute_batch("DROP TABLE shutdown_marker")?;
    drop(db);
    drop(writer(&path, existing_mode())?);
    assert_eq!(
        backup.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        5
    );
    Ok(())
}

#[test]
fn activating_a_v5_backup_freezes_the_inherited_claim_and_keeps_its_event_replayable() -> Result<()>
{
    use crate::open::{backup, tests::restore_mode};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup(&fixtures::v5_accepted_creation(&path)?, &copy)?;
    let db = writer(&copy, restore_mode(12))?;
    let row: (u64, u64, u64, u64) = db.query_row(
        "SELECT retained_after,high_water,(SELECT count(*) FROM events WHERE kind='restore_hold'),
            (SELECT count(*) FROM claims) FROM event_cursor",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(row, (0, 2, 1, 1));
    Ok(())
}
