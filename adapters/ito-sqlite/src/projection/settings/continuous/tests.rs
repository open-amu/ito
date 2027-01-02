//! Probe the actual migration guards with a bound writer. Old events
//! have been pruned, leaving the commands as the only durable evidence.

mod fixture;
mod limits;

use super::super::transfer;
use crate::Result;
use fixture::*;
use ito_domain::{ControlVersion, TaskId};
use rusqlite::{Connection, ErrorCode, StatementStatus, config::DbConfig};

fn refused(db: &Connection, sql: &str) {
    assert_eq!(
        db.execute(sql, [])
            .expect_err("unearned transport")
            .sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation),
        "{sql}"
    );
}

#[test]
fn only_a_consecutive_suffix_of_local_edits_preserves_authority() -> Result<()> {
    let db = writer()?;
    let task = TaskId::new(1).expect("task");
    for kind in [
        "queue",
        "limits",
        "files",
        "pause",
        "resume",
        "queue",
        "trackers",
        "files",
        "configure_sharing",
        "limits",
        "recheck",
        "queue",
        "select",
        "limits",
    ] {
        command(&db, kind)?;
    }
    let expected = [
        None,
        Some(2),
        Some(2),
        Some(2),
        None,
        None,
        Some(7),
        None,
        Some(9),
        None,
        Some(11),
        None,
        Some(13),
        None,
        Some(15),
    ];
    for (version, start) in (2..).zip(expected) {
        let issued = ControlVersion::new(version).expect("issued version");
        let settings = transfer(&db, task, issued)?;
        assert_eq!(
            settings.continuous_from.map(ControlVersion::get),
            start,
            "version {version}"
        );
    }
    Ok(())
}

#[test]
fn an_unchanged_published_prepare_can_cross_a_local_edit() -> Result<()> {
    let db = writer()?;
    command(&db, "queue")?;
    assert_eq!(db.execute(PREPARE, [])?, 1);
    let confirm = "UPDATE network_sessions SET phase='confirmed' WHERE slot='latest'";
    refused(&db, &confirm.replace("phase=", "control_version=2,phase="));
    assert_eq!(db.execute(confirm, [])?, 1);
    refused(&db, confirm);
    command(&db, "files")?;
    command(&db, "limits")?;
    refused(
        &db,
        "UPDATE network_sessions SET prepared_sequence=3,stage='activate',sequence=4,
        phase='pending',control_version=5,task_revision=7 WHERE slot='latest'",
    );
    assert_eq!(db.execute(PREPARE, [])?, 1);
    command(&db, "queue")?;
    refused(&db, PREPARE);
    Ok(())
}

#[test]
fn a_local_edit_cannot_bridge_a_withdrawal_or_a_reduced_budget() -> Result<()> {
    let db = writer()?;
    for boundary in [
        "pause",
        "select",
        "recheck",
        "configure_sharing",
        "trackers",
        "connections",
        "download",
        "upload",
    ] {
        db.execute_batch("SAVEPOINT boundary")?;
        command(&db, boundary)?;
        if boundary == "pause" {
            command(&db, "resume")?;
        }
        command(&db, "queue")?;
        refused(&db, PREPARE);
        assert_eq!(db.execute(CLOSE, [])?, 1);
        db.execute_batch("ROLLBACK TO boundary; RELEASE boundary;")?;
    }
    Ok(())
}

#[test]
fn a_matching_edit_still_needs_the_same_observation_and_publication() -> Result<()> {
    let db = writer()?;
    command(&db, "queue")?;
    for change in [
        "privacy='private'",
        "probe_mask=0",
        "explicit_peers=0",
        "user_mask=0",
        "source_mask=0",
        "output_authorized=0",
        "metered=1",
        "decision=zeroblob(15)",
        "session_download=65535,overlap_download=65535",
        "session_upload=8191,overlap_upload=8191",
        "session_connections=7,overlap_connections=7",
    ] {
        refused(
            &db,
            &PREPARE.replace("WHERE binding_id", &format!(",{change} WHERE binding_id")),
        );
    }
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    db.execute("UPDATE network_publication SET published=1", [])?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, true)?;
    refused(&db, PREPARE);
    Ok(())
}

#[test]
fn historical_reads_do_not_scan_an_unbroken_run_of_edits() -> Result<()> {
    let db = writer()?;
    command(&db, "queue")?;
    let steps = |version| -> Result<i32> {
        let mut query = db.prepare(
            "SELECT continuous_from FROM task_continuity WHERE task_id=1 AND control_version=?1",
        )?;
        assert_eq!(query.query_row([version], |r| r.get::<_, u64>(0))?, 2);
        assert_eq!(query.get_status(StatementStatus::FullscanStep), 0);
        Ok(query.get_status(StatementStatus::VmStep))
    };
    let first = steps(3)?;
    for _ in 0..64 {
        command(&db, "queue")?;
    }
    assert_eq!(steps(67)?, first);
    command(&db, "trackers")?;
    assert_eq!(steps(3)?, first);
    Ok(())
}

#[test]
fn a_refused_choice_never_reinstates_an_earlier_slot_preference() -> Result<()> {
    let db = writer()?;
    db.execute_batch(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         VALUES(1,4,7,'select','applied',8,1);
         UPDATE selection_heads SET confirmed_version=1,pending_version=NULL,confirmations=1;
         UPDATE tasks SET revision=5,updated_seq=5;
         UPDATE event_cursor SET high_water=5,retained_after=5;",
    )?;
    let task = TaskId::new(1).expect("task");
    let preference = |number| {
        transfer(&db, task, ControlVersion::new(number).expect("version")).map(|s| s.first)
    };
    command(&db, "files")?;
    let original = preference(3)?;
    assert_ne!(original, Default::default());
    command(&db, "select")?;
    db.execute_batch(
        "INSERT INTO selections VALUES(4,8,2,4,1);
         INSERT INTO payloads VALUES(4,x'000000000000000c',x'00000000000000000000000000000005');
         INSERT INTO payload_claims VALUES(4,x'00000000000000000000000000000005');
         INSERT INTO selection_members VALUES(4,2,x'000000000000000c');
         UPDATE selection_heads SET selection_version=2,pending_version=2;",
    )?;
    assert_eq!(preference(4)?, Default::default());
    let current = crate::projection::task(&db, task)?.expect("pending");
    let binding = current.writers().bindings().next().expect("bound writer");
    let prior = current.confirmed_selection().expect("prior");
    let next = current.latest_selection().expect("next");
    assert_ne!(prior, next);
    crate::commit::selection_unpinned(&db, binding, next)?;
    let fallback = crate::projection::task(&db, task)?.expect("fallback");
    assert_eq!(
        fallback.selection(),
        Some(ito_domain::SelectionStatus::Confirmed(prior))
    );
    assert_eq!(preference(4)?, Default::default());
    assert_eq!(preference(3)?, original);
    Ok(())
}

#[test]
fn a_missing_boundary_cannot_make_a_preference_cross_a_later_selection() -> Result<()> {
    let db = writer()?;
    command(&db, "files")?;
    command(&db, "select")?;
    db.execute("DELETE FROM receipts WHERE control_version=4", [])?;
    let current = transfer(
        &db,
        TaskId::new(1).expect("task"),
        ControlVersion::new(4).expect("version"),
    );
    assert!(matches!(current, Err(crate::StoreError::Corrupt)));
    Ok(())
}
