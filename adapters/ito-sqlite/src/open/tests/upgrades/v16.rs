//! The first writerless read must not be invented while upgrading an old
//! retirement. Failed DDL leaves the same retirement in a reusable backup.

mod import_limits;
mod members;
mod network;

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
        assert!(db.table_exists(Some("main"), "source_keys")?);
        assert!(db.prepare(
            "SELECT 1 FROM source_keys WHERE singleton=1 AND active_version IS NULL AND pending_version IS NULL",
        )?.exists([])?);
        for table in [
            "task_titles",
            "task_file_names",
            "saved_files",
            "host_tasks",
            "recheck_requests",
            "exit_reviews",
            "sharing_intents",
            "exports",
            "deletion_grants",
            "deletions",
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
fn a_v16_metadata_set_prevents_replay_provisioning_after_upgrade_and_restore() -> Result<()> {
    use crate::{SqliteStore, open::tests::profile::Time};

    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("source.db");
    let copy = dir.path().join("source.db.before-v16.bak");
    let db = fixtures::v16_retired(&path)?;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "INSERT INTO metadata_sources VALUES ((11<<32)|45,1,'tracker',0,X'01');
         INSERT INTO metadata_source_sets
         SELECT execution_id,7,4,execution_id,binding_id,manifest_id,layout,1,zeroblob(32)
         FROM content_layouts WHERE execution_id=((11<<32)|45);",
    )?;
    tx.commit()?;
    drop(db);
    let upgraded = SqliteStore::open(&path, existing_mode(), Time(1_767_225_600))?;
    assert_eq!(upgraded.active_key(), Ok(None));
    let old = upgraded.reserve_key().expect("upgraded");
    assert!(!old.can_provision());
    assert_eq!(upgraded.publish_key(old), Ok(()));
    upgraded.close()?;
    let restored = SqliteStore::restore(&path, &copy, None, Time(1_767_225_600))?;
    assert_eq!(restored.active_key(), Ok(None));
    assert_eq!(
        restored.publish_key(old),
        Err(ito_ports::store::StoreFailure::WrongEpoch)
    );
    assert!(!restored.reserve_key().expect("restored").can_provision());
    restored.close()
}

#[test]
fn a_failed_export_upgrade_preserves_the_backup_without_manufacturing_a_publication() -> Result<()>
{
    failed_upgrade("guard_export", "exports")
}

#[test]
fn a_failed_deletion_upgrade_keeps_the_original_without_any_grant() -> Result<()> {
    failed_upgrade("guard_deletion_grant", "deletion_grants")
}

#[test]
fn a_failed_internal_cleanup_upgrade_cannot_create_a_work_queue() -> Result<()> {
    failed_upgrade("guard_deletion", "deletions")
}

#[test]
fn a_failed_host_task_upgrade_restores_the_previous_tasks_events_and_guards() -> Result<()> {
    failed_upgrade("guard_host_task", "host_tasks")
}

#[test]
fn a_collision_on_the_rebuilt_event_guard_keeps_the_original_tables_and_backup() -> Result<()> {
    failed_upgrade(
        "guard_rebuilt_invalidation_event",
        "completion_invalidations",
    )
}

#[test]
fn a_failed_source_key_upgrade_keeps_the_whole_old_catalog_and_backup() -> Result<()> {
    failed_upgrade("guard_source_keys", "source_keys")
}

#[test]
fn a_failed_cutover_restores_the_original_network_format_and_retains_the_v16_backup() -> Result<()>
{
    failed_upgrade("guard_network_cutover", "network_cutover")
}

#[test]
fn a_failed_rate_upgrade_restores_the_old_tables_and_both_copies() -> Result<()> {
    failed_upgrade("issue_session_budget", "task_edits")
}

fn failed_upgrade(trigger: &str, table: &str) -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("host.db"))?;
    let events = {
        let db = fixtures::v16_retired(&path)?;
        // The conflict must survive the task and operation rebuilds.
        db.execute_batch(&format!(
            "CREATE TRIGGER {trigger} AFTER INSERT ON principals BEGIN SELECT 1; END;",
        ))?;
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
        assert!(!db.table_exists(Some("main"), table)?);
        assert_eq!(
            db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, u64>(0))?,
            events
        );
    }
    Connection::open(&path)?.execute_batch(&format!("DROP TRIGGER {trigger}"))?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert!(db.table_exists(Some("main"), "host_tasks")?);
        assert!(db.table_exists(Some("main"), table)?);
        assert_eq!(
            db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, u64>(0))?,
            events
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(!db.prepare("SELECT 1 FROM exit_reviews")?.exists([])?);
    }
    assert!(path.with_file_name("host.db.before-v16-2.bak").is_file());
    Ok(())
}

#[test]
fn a_failed_exit_review_upgrade_preserves_the_original_and_never_backfills_proof() -> Result<()> {
    failed_upgrade("immutable_exit_review", "exit_reviews")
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

#[test]
fn failed_recheck_upgrade_preserves_operations_and_the_old_backup() -> Result<()> {
    failed_upgrade("guard_check_intent", "recheck_requests")
}

#[test]
fn failed_sharing_intent_upgrade_restores_the_original_receipts_and_events() -> Result<()> {
    failed_upgrade(
        "guard_rebuilt_invalidation_event_with_sharing",
        "completion_invalidations",
    )?;
    failed_upgrade("guard_sharing_intent", "sharing_intents")
}

#[test]
fn a_conflict_after_the_task_command_rebuild_restores_both_v16_copies() -> Result<()> {
    failed_upgrade(
        "guard_rebuilt_invalidation_event_with_settings",
        "task_edits",
    )
}
