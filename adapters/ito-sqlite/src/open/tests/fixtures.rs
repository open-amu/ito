//! Reproduce each historical format using a fixed set of migrations.
//! Later samples reuse the v1 window. Writer histories originate in v2.

use std::path::Path;

use rusqlite::Connection;

use crate::Result;

pub(super) fn v1_request_window(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    for sql in [
        include_str!("../../../migrations/001_meta.sql"),
        include_str!("../../../migrations/002_projection.sql"),
        include_str!("../../../migrations/003_acceptance.sql"),
        include_str!("fixtures/v1_request_window.sql"),
    ] {
        db.execute_batch(sql)?;
    }
    Ok(db)
}

fn with_history_schema(path: &Path) -> Result<Connection> {
    let db = v1_request_window(path)?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    db.execute_batch(include_str!("../../../migrations/004_store_history.sql"))?;
    Ok(db)
}

pub(super) fn v2_writer_history(path: &Path) -> Result<Connection> {
    let db = with_history_schema(path)?;
    db.execute_batch(include_str!("fixtures/v2_writer_history.sql"))?;
    Ok(db)
}

fn apply_v3_schema(db: &Connection) -> Result<()> {
    for sql in [
        include_str!("../../../migrations/005_dispatch_revision.sql"),
        include_str!("../../../migrations/006_recovery.sql"),
        include_str!("../../../migrations/007_identities.sql"),
        include_str!("../../../migrations/008_event_freeze.sql"),
        include_str!("../../../migrations/009_inventory.sql"),
    ] {
        db.execute_batch(sql)?;
    }
    Ok(())
}

pub(super) fn v3_pending_reservation(path: &Path) -> Result<Connection> {
    let db = with_history_schema(path)?;
    apply_v3_schema(&db)?;
    db.execute_batch(include_str!("fixtures/v3_pending_reservation.sql"))?;
    Ok(db)
}

pub(super) fn v4_accepted_creation(path: &Path) -> Result<Connection> {
    let db = v3_pending_reservation(path)?;
    db.execute_batch(include_str!(
        "../../../migrations/010_reservation_limits.sql"
    ))?;
    db.execute_batch(include_str!("fixtures/v4_accepted_creation.sql"))?;
    Ok(db)
}

/// Writer and inventory history immediately before control actions existed.
pub(super) fn v4_writer_history(path: &Path) -> Result<Connection> {
    let db = v2_writer_history(path)?;
    let tx = db.unchecked_transaction()?;
    apply_v3_schema(&tx)?;
    tx.execute_batch(include_str!(
        "../../../migrations/010_reservation_limits.sql"
    ))?;
    tx.pragma_update(None, "user_version", 4)?;
    tx.commit()?;
    Ok(db)
}

fn apply_v5_schema(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    for sql in [
        include_str!("../../../migrations/011_controls.sql"),
        include_str!("../../../migrations/012_recovery.sql"),
        include_str!("../../../migrations/013_lifecycle.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", 5)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn v5_accepted_creation(path: &Path) -> Result<Connection> {
    let db = v4_accepted_creation(path)?;
    apply_v5_schema(&db)?;
    Ok(db)
}

pub(super) fn v5_stop_children(path: &Path) -> Result<Connection> {
    let db = v4_writer_history(path)?;
    apply_v5_schema(&db)?;
    db.execute_batch(include_str!("fixtures/v5_stop_children.sql"))?;
    Ok(db)
}

fn apply_v6_schema(db: &Connection) -> Result<()> {
    for sql in [
        include_str!("../../../migrations/014_files.sql"),
        include_str!("../../../migrations/015_watch.sql"),
        include_str!("../../../migrations/016_shutdown.sql"),
        include_str!("../../../migrations/017_stop_pages.sql"),
    ] {
        db.execute_batch(sql)?;
    }
    Ok(())
}

pub(super) fn v6_partial_stop(path: &Path) -> Result<Connection> {
    let db = v5_stop_children(path)?;
    let tx = db.unchecked_transaction()?;
    apply_v6_schema(&tx)?;
    tx.execute_batch(include_str!("fixtures/v6_partial_stop.sql"))?;
    tx.commit()?;
    Ok(db)
}

pub(super) fn v7_paused_selection(path: &Path) -> Result<Connection> {
    let db = v5_accepted_creation(path)?;
    let tx = db.unchecked_transaction()?;
    apply_v6_schema(&tx)?;
    for sql in [
        include_str!("../../../migrations/018_selection_events.sql"),
        include_str!("../../../migrations/019_selections.sql"),
        include_str!("../../../migrations/020_selection_controls.sql"),
        include_str!("fixtures/v7_paused_selection.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn v8_rechecking(path: &Path) -> Result<Connection> {
    let db = v7_paused_selection(path)?;
    let tx = db.unchecked_transaction()?;
    for sql in [
        include_str!("../../../migrations/021_restart.sql"),
        include_str!("../../../migrations/022_checkpoints.sql"),
        include_str!("fixtures/v8_rechecking.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn v9_completed(path: &Path) -> Result<Connection> {
    let db = v8_rechecking(path)?;
    let tx = db.unchecked_transaction()?;
    for sql in [
        include_str!("fixtures/v8_completed.sql"),
        include_str!("../../../migrations/023_restart_sources.sql"),
        include_str!("fixtures/v9_completed.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn v10_clean_profile(path: &Path) -> Result<Connection> {
    let db = v9_completed(path)?;
    let tx = db.unchecked_transaction()?;
    for sql in [
        include_str!("../../../migrations/024_sharing_meter.sql"),
        include_str!("../../../migrations/025_sharing.sql"),
        include_str!("fixtures/v10_clean_profile.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn v11_unclean_profile(path: &Path) -> Result<Connection> {
    let db = v10_clean_profile(path)?;
    let tx = db.unchecked_transaction()?;
    for sql in [
        include_str!("../../../migrations/026_network.sql"),
        include_str!("../../../migrations/027_network_sessions.sql"),
        include_str!("../../../migrations/028_network_session_guards.sql"),
        include_str!("../../../migrations/029_network_sources.sql"),
        include_str!("../../../migrations/030_metadata_sources.sql"),
        include_str!("../../../migrations/031_tracker_budget.sql"),
        include_str!("fixtures/v11_unclean_profile.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn v12_uncertain_create(path: &Path) -> Result<Connection> {
    let db = v11_unclean_profile(path)?;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(include_str!("../../../migrations/032_session_exits.sql"))?;
    tx.execute_batch(include_str!("fixtures/v12_uncertain_create.sql"))?;
    tx.commit()?;
    Ok(db)
}

pub(super) fn v13_released_create(path: &Path) -> Result<Connection> {
    let db = v12_uncertain_create(path)?;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(include_str!("../../../migrations/033_create_exits.sql"))?;
    tx.execute_batch(include_str!("fixtures/v13_released_create.sql"))?;
    tx.commit()?;
    Ok(db)
}

pub(super) fn v14_checkpoints(path: &Path) -> Result<Connection> {
    let db = v13_released_create(path)?;
    let tx = db.unchecked_transaction()?;
    for sql in [
        include_str!("../../../migrations/034_metainfo.sql"),
        include_str!("../../../migrations/035_preselection.sql"),
        include_str!("../../../migrations/036_retirement.sql"),
        include_str!("../../../migrations/037_network_shares.sql"),
        include_str!("fixtures/v14_checkpoints.sql"),
    ] {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn v15_unsettled(path: &Path) -> Result<Connection> {
    let db = v14_checkpoints(path)?;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(include_str!("../../../migrations/038_completion.sql"))?;
    tx.execute_batch(include_str!("fixtures/v15_unsettled.sql"))?;
    tx.commit()?;
    Ok(db)
}

pub(super) fn v16_retired(path: &Path) -> Result<Connection> {
    let db = v15_unsettled(path)?;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(include_str!("../../../migrations/039_process_lock.sql"))?;
    tx.execute_batch(include_str!("fixtures/v16_retired.sql"))?;
    tx.commit()?;
    Ok(db)
}
