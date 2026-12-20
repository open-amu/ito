use rusqlite::Connection;
use std::path::Path;

use super::legacy;
use crate::open::tests::{OpenMode, backup, create, epoch, existing, profile, restore, writer};
use crate::{Result, StoreError};

fn v2(path: &Path) -> Result<Connection> {
    legacy(path)?;
    let db = Connection::open(path)?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    db.execute_batch(include_str!("../../../../migrations/004_store_history.sql"))?;
    db.execute_batch(include_str!("history_v2.sql"))?;
    Ok(db)
}

#[test]
fn v2_with_prior_restore_and_live_identities_requires_independent_verification() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    v2(&path)?.execute_batch(
        "INSERT INTO store_epochs VALUES (12,11,'restored');
         UPDATE store_meta SET store_epoch=12;",
    )?;
    let before = std::fs::read(&path)?;
    let mode = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    assert!(matches!(
        writer(&path, mode),
        Err(StoreError::AmbiguousHistory)
    ));
    assert_eq!(std::fs::read(&path)?, before);
    Ok(())
}

#[test]
fn a_v2_backup_can_be_activated_directly_in_a_new_range() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup(&v2(&path)?, &copy)?;
    let db = writer(&copy, restore(12))?;
    let totals: (u64, u64) = db.query_row(
        "SELECT count(*),sum(frozen) FROM events WHERE kind='restore_hold'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(totals, (2, 2));
    let state: (u64, u64) = db.query_row(
        "SELECT store_epoch, serial FROM identity_sequence",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(state, (12, 0));
    Ok(())
}

#[test]
fn out_of_range_epochs_cannot_reserve_files_or_consume_backups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let high = i32::MAX as u64 + 1;
    let mode = OpenMode::Create {
        profile: profile(7),
        epoch: epoch(high),
    };
    assert!(matches!(writer(&path, mode), Err(StoreError::OutOfRange)));
    assert!(!path.exists());
    let copy = dir.path().join("copy.db");
    backup(&writer(&path, create())?, &copy)?;
    assert!(matches!(
        writer(&copy, restore(high)),
        Err(StoreError::OutOfRange)
    ));
    writer(&copy, restore(high - 1))?;
    Ok(())
}

#[test]
fn v2_historical_freeze_survives_pruning_without_relabeling_current_conflicts() -> Result<()> {
    use ito_domain::TaskId;

    for pruned_through in [0, 7] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.db");
        v2(&path)?.execute("DELETE FROM events WHERE seq<=?1", [pruned_through])?;
        let db = writer(&path, existing())?;
        let id = TaskId::new(1).expect("task");
        let task = crate::projection::task(&db, id)?.expect("migrated task");
        assert_eq!(task.revision().get(), 9);
        assert_eq!(task.historical_writers().len(), 1);
        assert_eq!(task.quarantined_writers().len(), 2);
        let mut events = db.prepare("SELECT seq, kind, frozen FROM events ORDER BY seq")?;
        let mut rows = events.query([])?;
        for (seq, kind, frozen) in [
            (1, "create", false),
            (2, "create", false),
            (3, "dispatch", false),
            (4, "uncertain", false),
            (5, "not_applied", false),
            (6, "dispatch", false),
            (7, "historical_writer", true),
            (8, "bound", true),
            (9, "dispatch", false),
            (10, "quarantine", true),
            (11, "remove", true),
        ] {
            if seq > pruned_through {
                let row = rows.next()?.expect("retained event");
                assert_eq!(row.get::<_, i64>(0)?, seq);
                assert_eq!(row.get::<_, String>(1)?, kind, "event {seq}");
                assert_eq!(
                    row.get::<_, bool>(2)?,
                    frozen,
                    "event {seq}, pruned through {pruned_through}"
                );
            }
        }
        assert!(rows.next()?.is_none());
    }
    Ok(())
}

#[test]
fn upgrading_repairs_a_lookup_suspended_before_timeout_only() -> Result<()> {
    for early in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.db");
        {
            let db = v2(&path)?;
            db.execute_batch(
                "UPDATE tasks SET desired='removed',control_version=2,revision=4,updated_seq=13 WHERE task_id=2;
                 UPDATE attempts SET was_uncertain=1 WHERE execution_id=2;
                 UPDATE outbox SET state='uncertain' WHERE execution_id=2;
                 INSERT INTO inventories VALUES (2,1,'suspended',3,1,0);
                 UPDATE event_cursor SET high_water=13;"
            )?;
            db.execute_batch(if early {
                "INSERT INTO events VALUES (12,2,3,2,'remove','removed','dispatching'),
                                           (13,2,4,2,'uncertain','removed','uncertain');"
            } else {
                "INSERT INTO events VALUES (12,2,3,1,'uncertain','run','uncertain'),
                                           (13,2,4,2,'remove','removed','uncertain');"
            })?;
        }
        let db = writer(&path, existing())?;
        let state: (String, u64, u64) = db.query_row(
            "SELECT status,revision,lease FROM inventories WHERE execution_id=2",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let expected = if early {
            ("pending", 4)
        } else {
            ("suspended", 3)
        };
        assert_eq!(state, (expected.0.to_owned(), expected.1, 1));
    }
    Ok(())
}

#[test]
fn failing_the_second_hold_rolls_back_activation_and_the_first_hold() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    drop(v2(&path)?);
    let db = writer(&path, existing())?;
    db.execute_batch(
        "CREATE TRIGGER skip_second_hold BEFORE INSERT ON events
                      WHEN NEW.kind='restore_hold' AND NEW.task_id=2
                      BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    backup(&db, &copy)?;
    assert!(matches!(
        writer(&copy, restore(12)),
        Err(StoreError::Corrupt)
    ));
    {
        let failed = Connection::open(&copy)?;
        let untouched: bool = failed.query_row(
            "SELECT m.store_epoch=11 AND s.store_epoch=11 AND high_water=11
                  AND NOT EXISTS (SELECT 1 FROM tasks WHERE frozen_after_restore=1)
                  AND NOT EXISTS (SELECT 1 FROM events WHERE kind='restore_hold')
             FROM store_meta m, identity_sequence s, event_cursor",
            [],
            |row| row.get(0),
        )?;
        assert!(untouched);
        failed.execute_batch("DROP TRIGGER skip_second_hold")?;
    }
    writer(&copy, restore(12))?;
    Ok(())
}
