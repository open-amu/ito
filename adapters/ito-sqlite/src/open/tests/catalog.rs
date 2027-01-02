//! Keep published formats independent of the production catalog. A new
//! migration must be registered exactly once and retain earlier safeguards.

use std::path::Path;

use super::{create_mode, existing_mode, fixtures};
use crate::open::{schema, writer};
use crate::{Result, StoreError};

#[test]
fn versions_are_contiguous_and_execute_every_pinned_script_in_order() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut pinned = include_str!("../../../migrations.sha256").lines();
    let mut latest = 0;
    for (schema_version, scripts) in schema::registered() {
        assert_eq!(schema_version, latest + 1);
        assert!(!scripts.is_empty(), "empty schema v{schema_version}");
        for script in scripts {
            let (_, path) = pinned
                .next()
                .expect("unexpected extra script")
                .split_once("  ")
                .expect("checksum and file name");
            let sql = std::fs::read_to_string(root.join(path))?;
            assert_eq!(*script, sql, "expected {path} in v{schema_version}");
        }
        latest = schema_version;
    }
    assert_eq!(latest, schema::CURRENT);
    assert_eq!(pinned.next(), None, "migration missing from catalog");
    Ok(())
}

#[test]
fn each_version_defines_each_trigger_only_once_across_all_its_scripts() {
    for (schema_version, scripts) in schema::registered() {
        let mut triggers = std::collections::BTreeSet::new();
        for line in scripts.iter().flat_map(|script| script.lines()) {
            let mut words = line.split_ascii_whitespace();
            if (words.next(), words.next()) == (Some("CREATE"), Some("TRIGGER")) {
                let name = words.next().expect("trigger name").to_ascii_lowercase();
                assert!(
                    triggers.insert(name.clone()),
                    "repeated trigger {name} in v{schema_version}"
                );
            }
        }
    }
}

#[test]
fn historical_references_require_objects_from_their_own_version() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let root = dir.path();
    for (db, damage) in [
        (
            fixtures::v1_request_window(&root.join("v1"))?,
            "DROP INDEX one_create",
        ),
        (
            fixtures::v2_writer_history(&root.join("v2"))?,
            "DROP TABLE writer_build",
        ),
        (
            fixtures::v3_pending_reservation(&root.join("v3"))?,
            "DROP TRIGGER guard_dispatch_revision",
        ),
        (
            fixtures::v4_accepted_creation(&root.join("v4"))?,
            "DROP INDEX reservation_output",
        ),
        (
            fixtures::v5_stop_children(&root.join("v5"))?,
            "DROP INDEX one_pending_control",
        ),
        (
            fixtures::v6_partial_stop(&root.join("v6"))?,
            "DROP TRIGGER advance_retention",
        ),
        (
            fixtures::v7_paused_selection(&root.join("v7"))?,
            "DROP TRIGGER guard_selection_head",
        ),
        (
            fixtures::v8_rechecking(&root.join("v8"))?,
            "DROP TRIGGER check_restart",
        ),
        (
            fixtures::v9_completed(&root.join("v9"))?,
            "DROP VIEW restart_sources",
        ),
        (
            fixtures::v10_clean_profile(&root.join("v10"))?,
            "DROP TRIGGER check_meter_fence",
        ),
        (
            fixtures::v11_unclean_profile(&root.join("v11"))?,
            "DROP TRIGGER guard_network_policy",
        ),
        (
            fixtures::v12_uncertain_create(&root.join("v12"))?,
            "DROP TRIGGER guard_session_exit",
        ),
        (
            fixtures::v13_released_create(&root.join("v13"))?,
            "DROP TRIGGER guard_create_exit",
        ),
        (
            fixtures::v14_checkpoints(&root.join("v14"))?,
            "DROP TRIGGER guard_retirement",
        ),
        (
            fixtures::v15_unsettled(&root.join("v15"))?,
            "DROP TRIGGER guard_completion",
        ),
    ] {
        let schema_version = schema::read_version(&db, false)?;
        schema::check_objects(&db, schema_version)?;
        db.execute_batch(damage)?;
        assert!(
            matches!(
                schema::check_objects(&db, schema_version),
                Err(StoreError::UnsupportedFormat)
            ),
            "v{schema_version} accepted {damage}"
        );
    }
    Ok(())
}

#[test]
fn an_upgrade_rechecks_legacy_history_under_the_write_lock() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let mut db = fixtures::v2_writer_history(&dir.path().join("v2"))?;
    let schema_version = schema::preflight(&db, existing_mode())?;
    schema::check_objects(&db, schema_version)?;

    // The identity and user_version still match the earlier preflight, but a
    // restored history with tasks can no longer prove unambiguous identifiers.
    db.execute_batch(
        "INSERT INTO store_epochs VALUES (8,NULL,'created');
         UPDATE store_epochs SET previous_epoch=8,reason='restored' WHERE store_epoch=11;",
    )?;
    let tx = db.transaction()?;
    assert!(matches!(
        schema::activate(&tx, existing_mode(), schema_version),
        Err(StoreError::AmbiguousHistory)
    ));
    assert_eq!(schema::read_version(&tx, false)?, schema_version);
    assert!(
        !tx.prepare("SELECT 1 FROM sqlite_schema WHERE name='identity_sequence'")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn allocator_validation_covers_every_format_that_uses_epoch_ranges() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let root = dir.path();
    let current = root.join("current");
    fixtures::v4_accepted_creation(&current)?;
    for db in [
        fixtures::v3_pending_reservation(&root.join("v3"))?,
        fixtures::v4_accepted_creation(&root.join("v4"))?,
        writer(&current, existing_mode())?,
    ] {
        let schema_version = schema::read_version(&db, false)?;
        db.execute("UPDATE identity_sequence SET serial=0", [])?;
        assert!(
            matches!(
                schema::check_objects(&db, schema_version),
                Err(StoreError::Corrupt)
            ),
            "v{schema_version} accepted a sequence behind issued identities"
        );
    }
    Ok(())
}

#[test]
fn epoch_history_is_seeded_once_for_creation_and_upgrade() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    for (mode, reason) in [(create_mode(), "created"), (existing_mode(), "upgraded")] {
        let path = dir.path().join(reason);
        if mode == existing_mode() {
            fixtures::v1_request_window(&path)?;
        }
        drop(writer(&path, mode)?);
        let reopened = writer(&path, existing_mode())?;
        let epochs: Vec<String> = reopened
            .prepare("SELECT reason FROM store_epochs")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(epochs, [reason]);
    }
    Ok(())
}

#[test]
fn repeated_opens_reuse_only_the_compiled_reference_and_recheck_live_guards() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let db = writer(&dir.path().join("current.db"), create_mode())?;
    schema::check_objects(&db, schema::CURRENT)?;
    db.execute_batch(
        "DROP TRIGGER confirm_saved_file;
                       CREATE TRIGGER confirm_saved_file BEFORE UPDATE ON saved_files
                       BEGIN SELECT 1; END;",
    )?;
    assert!(matches!(
        schema::check_objects(&db, schema::CURRENT),
        Err(StoreError::UnsupportedFormat)
    ));
    Ok(())
}
