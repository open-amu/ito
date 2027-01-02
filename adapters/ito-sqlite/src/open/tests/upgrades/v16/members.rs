//! Shrink no historical claim while changing the number of members.
//! Only the width of each encoded record and the manifest bind counts.

use super::{Connection, Result, existing_mode, file, fixtures, writer};
use rusqlite::{ErrorCode, types::Value};

fn retained(db: &Connection) -> Result<Vec<Vec<Value>>> {
    let mut snapshot = Vec::new();
    for table in [
        "file_manifests",
        "artifacts",
        "file_claims",
        "content_layouts",
        "selections",
        "selection_members",
        "payloads",
        "metadata_source_sets",
    ] {
        let mut statement = db.prepare(&format!("SELECT * FROM {table} ORDER BY 1,2"))?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            snapshot.push(
                (0..columns)
                    .map(|i| row.get(i))
                    .collect::<rusqlite::Result<_>>()?,
            );
        }
    }
    Ok(snapshot)
}

#[test]
fn a_retired_selection_and_its_claims_survive_rebuilding_file_tables() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("profile.db"))?;
    let before = retained(&fixtures::v16_retired(&path)?)?;
    assert!(!before.is_empty());
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert_eq!(retained(&db)?, before);
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    }
    let backup = file::read_only(&path.with_file_name("profile.db.before-v16.bak"))?;
    assert_eq!(retained(&backup)?, before);
    Ok(())
}

// Probe the actual STRICT column constraints independently of the
// publication triggers. Historical rows must still satisfy both.
#[test]
fn membership_has_no_independent_count_limit_and_still_requires_whole_slots() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("profile.db"))?;
    fixtures::v16_retired(&path)?;
    let db = writer(&path, existing_mode())?;
    for (table, values, invalid) in [
        ("file_manifests", "1,randomblob(16),randomblob(16),?1", 0),
        (
            "artifacts",
            "1,?1,'path','key','boundary',randomblob(16)",
            -1,
        ),
        ("selections", "1,1,1,NULL,?1", 0),
        ("content_layouts", "1,NULL,1,zeroblob(8+16*?1)", 0),
        (
            "metadata_source_sets",
            "1,1,1,1,1,1,zeroblob(8+16*?1),1,zeroblob(32)",
            0,
        ),
        ("task_titles", "1,'title',zeroblob(32),zeroblob(32),1,?1", 0),
        ("task_file_names", "1,?1,'path',1", 0),
        (
            "saved_files",
            "1,?1,randomblob(16),randomblob(16),randomblob(16),'path',randomblob(16),zeroblob(32)",
            0,
        ),
        ("deletion_grants", "1,1,1,1,1,1,2,?1,zeroblob(32)", -1),
    ] {
        let sql: String = db.query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
            [table],
            |r| r.get(0),
        )?;
        let probe = Connection::open_in_memory()?;
        probe.pragma_update(None, "foreign_keys", false)?;
        probe.execute_batch(&sql)?;
        let insert = format!("INSERT INTO {table} VALUES({values})");
        for count in [257, 2000, 8193, 100_000] {
            assert_eq!(probe.execute(&insert, [count]), Ok(1), "{table}, {count}");
            assert_eq!(probe.execute(&format!("DELETE FROM {table}"), [])?, 1);
        }
        assert_eq!(
            probe
                .execute(&insert, [invalid])
                .expect_err("invalid count")
                .sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "{table}"
        );
    }
    Ok(())
}

#[test]
fn an_incomplete_layout_slot_is_never_a_manifest() {
    for count in [1, 8192, 8193, 100_000] {
        let length = 8 + 16 * count;
        assert_eq!(
            crate::selection::slot_count(length).expect("whole layout"),
            count
        );
        assert!(crate::selection::slot_count(length - 1).is_err());
        assert!(crate::selection::slot_count(length + 1).is_err());
    }
    assert!(crate::selection::slot_count(8).is_err());
}

#[test]
fn a_failed_materialization_migration_preserves_all_v16_claims() -> Result<()> {
    super::failed_upgrade("confirm_saved_file", "saved_files")
}

#[test]
fn replacing_a_member_probes_each_unique_key_without_scanning_its_siblings() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("profile.db"))?;
    fixtures::v16_retired(&path)?;
    let db = writer(&path, existing_mode())?;
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_TRIGGER_EQP,
        true,
    )?;
    let plan = db
        .prepare(
            "EXPLAIN QUERY PLAN UPDATE saved_files SET object_token=randomblob(16),
               path='Album/new',digest=randomblob(32),inode=randomblob(16)
               WHERE task_id=1 AND file_id=1",
        )?
        .query_map([], |row| row.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for key in ["path", "file_token", "object_token"] {
        assert!(
            plan.iter()
                .any(|step| step.starts_with("SEARCH saved_files ")
                    && step.contains(&format!("task_id=? AND {key}=?"))),
            "{key} {plan:?}"
        );
    }
    Ok(())
}
