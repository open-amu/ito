//! The first writerless read must not be invented while upgrading an old
//! retirement. Failed DDL leaves the same retirement in a reusable backup.

use super::{CURRENT, Connection, Result, StoreError, existing_mode, fixtures, writer};
use crate::open::{file, schema};

#[test]
fn upgrading_a_parked_task_does_not_invalidate_its_inherited_selection() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("old.db"))?;
    fixtures::v16_retired(&path)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert_eq!(schema::read_version(&db, false)?, CURRENT);
        assert!(db.table_exists(Some("main"), "completion_invalidations")?);
        for table in [
            "task_titles",
            "task_file_names",
            "saved_files",
            "host_tasks",
        ] {
            assert!(db.table_exists(Some("main"), table)?);
            assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
        }
        let id = ito_domain::TaskId::new((11 << 32) | 46).expect("retired task");
        let task = crate::projection::task(&db, id)?.expect("retained");
        assert_eq!(task.revision().get(), 7);
        assert!(task.inherited_selection());
        assert_eq!(task.completion(), None);
        assert!(
            !db.prepare("SELECT 1 FROM completion_invalidations")?
                .exists([])?
        );
    }
    let copy = file::read_only(&path.with_file_name("old.db.before-v16.bak"))?;
    assert_eq!(schema::read_version(&copy, true)?, 16);
    schema::check_objects(&copy, 16)
}

#[test]
fn a_failed_host_task_upgrade_restores_the_previous_tasks_events_and_guards() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("host.db"))?;
    let events = {
        let db = fixtures::v16_retired(&path)?;
        db.execute_batch(
            "CREATE TRIGGER guard_host_task AFTER INSERT ON operations BEGIN SELECT 1; END;",
        )?;
        db.query_row("SELECT count(*) FROM events", [], |row| {
            row.get::<_, u64>(0)
        })?
    };
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let copy = path.with_file_name("host.db.before-v16.bak");
    for (source, isolated) in [(&path, false), (&copy, true)] {
        let db = file::read_only(source)?;
        assert_eq!(schema::read_version(&db, isolated)?, 16);
        schema::check_objects(&db, 16)?;
        assert!(!db.table_exists(Some("main"), "host_tasks")?);
        assert_eq!(
            db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, u64>(0))?,
            events
        );
    }
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_host_task")?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert!(db.table_exists(Some("main"), "host_tasks")?);
        assert_eq!(
            db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, u64>(0))?,
            events
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    }
    assert!(path.with_file_name("host.db.before-v16-2.bak").is_file());
    Ok(())
}

#[test]
fn failure_in_the_saved_file_script_rolls_back_the_entire_upgrade() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("saved.db"))?;
    fixtures::v16_retired(&path)?.execute_batch(
        "CREATE TRIGGER guard_saved_file AFTER INSERT ON tasks BEGIN SELECT 1; END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let copy = path.with_file_name("saved.db.before-v16.bak");
    for (source, isolated) in [(&path, false), (&copy, true)] {
        let db = file::read_only(source)?;
        assert_eq!(schema::read_version(&db, isolated)?, 16);
        schema::check_objects(&db, 16)?;
        for table in [
            "completion_invalidations",
            "task_titles",
            "task_file_names",
            "saved_files",
        ] {
            assert!(!db.table_exists(Some("main"), table)?);
        }
    }
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_saved_file")?;
    let fresh = writer(&path, existing_mode())?;
    assert!(fresh.table_exists(Some("main"), "saved_files")?);
    assert!(path.with_file_name("saved.db.before-v16-2.bak").is_file());
    Ok(())
}

#[test]
fn an_interrupted_invalidation_upgrade_keeps_the_original_database_and_backup() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("old.db"))?;
    fixtures::v16_retired(&path)?.execute_batch(
        "CREATE TRIGGER guard_invalidation_event AFTER INSERT ON operations BEGIN SELECT 1; END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let backup = path.with_file_name("old.db.before-v16.bak");
    for (source, isolated) in [(&path, false), (&backup, true)] {
        let db = file::read_only(source)?;
        assert_eq!(schema::read_version(&db, isolated)?, 16);
        assert!(
            db.prepare("SELECT 1 FROM retirements WHERE execution_id=((11 << 32) | 48)")?
                .exists([])?
        );
        assert!(!db.table_exists(Some("main"), "completion_invalidations")?);
    }
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_invalidation_event")?;
    drop(writer(&path, existing_mode())?);
    assert!(path.with_file_name("old.db.before-v16-2.bak").is_file());
    Ok(())
}
