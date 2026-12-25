//! An upgraded profile preserves old digests and watch watermarks.
//! Neither a complete picker nor an inherited policy grants upload rights.

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, SqliteStore, StoreError, open::tests::create_mode, projection};
use ito_domain::TaskId;
use ito_ports::{
    checkpoint::{CheckpointStore, MeterBaseline},
    clock::Clock,
    sharing::{SharingStatus, SharingStore},
};
use rusqlite::{Connection, OpenFlags};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        125
    }
}

#[test]
fn a_new_profile_requires_the_sharing_table_and_its_guards_on_reopen() -> Result<()> {
    for damage in [
        "DROP TABLE sharing_settings",
        "DROP TRIGGER check_meter_fence",
        "DROP INDEX resume_history",
        "DROP TRIGGER check_sharing_setting",
        "DROP TRIGGER protect_sharing_setting",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        writer(&path, create_mode())?;
        let db = writer(&path, existing_mode())?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            CURRENT
        );
        db.execute_batch(damage)?;
        drop(db);
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::UnsupportedFormat)
        ));
    }
    Ok(())
}

fn watermarks(db: &Connection) -> Result<(u64, u64, u64)> {
    Ok(db.query_row(
        "SELECT retained_after,high_water,(SELECT seq FROM events WHERE kind='checkpoint') FROM event_cursor",
        [],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
    )?)
}

#[test]
fn both_v9_slots_retain_their_digests_without_granting_a_completed_picker_uploads() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let before = watermarks(&fixtures::v9_completed(&path)?)?;
    let task_id = TaskId::new((11 << 32) | 42).expect("task");
    for (serial, downloaded) in [(2, 16_384), (1, 0)] {
        let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
        let task = store
            .read(|db| projection::task(db, task_id))?
            .expect("task");
        let saved = store
            .checkpoint(store.history, &task)
            .expect("capture")
            .expect("old slot");
        assert_eq!(saved.serial().get(), serial);
        assert_eq!(saved.stats().downloaded_bytes(), downloaded);
        assert_eq!(saved.stats().uploaded_bytes(), 0);
        assert_eq!(saved.stats().active_counter_ms(), 0);
        assert!(matches!(saved.baseline(), MeterBaseline::Open(_)));
        assert_eq!(
            store.sharing_status(store.history, &task),
            Ok(SharingStatus::default())
        );
        assert_eq!(store.read(watermarks)?, before);
        store.close()?;
        if serial == 2 {
            assert_eq!(
                Connection::open(&path)?.execute(
                    "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
                    []
                )?,
                1
            );
        }
    }
    assert!(dir.path().join("state.db.before-v9.bak").is_file());
    assert!(!dir.path().join("state.db.before-v9-2.bak").exists());
    Ok(())
}

#[test]
fn failed_sharing_upgrade_rolls_back_the_meter_and_preserves_the_unmodified_backup() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let backup = dir.path().join("state.db.before-v9.bak");
    fixtures::v9_completed(&path)?.execute_batch(
        "CREATE TRIGGER check_sharing_setting BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for source in [&path, &backup] {
        let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            9
        );
        assert!(
            !db.prepare(
                "SELECT 1 FROM pragma_table_info('checkpoints') WHERE name='active_counter'
                       UNION ALL SELECT 1 FROM sqlite_schema WHERE name='sharing_settings'"
            )?
            .exists([])?
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM checkpoints", [], |r| r
                .get::<_, i32>(0))?,
            2
        );
    }
    let saved = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER check_sharing_setting")?;
    writer(&path, existing_mode())?;
    writer(&path, existing_mode())?;
    assert_eq!(std::fs::read(&backup)?, saved);
    Ok(())
}
