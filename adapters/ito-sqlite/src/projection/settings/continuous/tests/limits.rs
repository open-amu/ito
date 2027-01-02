//! An unobserved reduction is still a withdrawal. The next assignment
//! must cross the barrier again before a larger grant can be confirmed.

use super::*;

const CONFIRM: &str = "UPDATE network_sessions SET phase='confirmed' WHERE slot='latest'";
const ACTIVATE: &str =
    "UPDATE network_sessions SET stage='activate',phase='pending',sequence=sequence+1,
     prepared_sequence=sequence,session_mask=1,session_connections=8,
     session_download=65536,session_upload=8192 WHERE slot='latest'";

fn start(db: &Connection, version: u64) -> Result<u64> {
    let task = TaskId::new(1).expect("task");
    let version = ControlVersion::new(version).expect("version");
    Ok(transfer(db, task, version)?
        .continuous_from
        .expect("local edit")
        .get())
}

#[test]
fn skipping_a_lower_limit_requires_a_new_barrier_but_subsequent_moves_do_not() -> Result<()> {
    for cap in ["connections", "download", "upload"] {
        let db = writer()?;
        command(&db, cap)?;
        command(&db, "files")?;
        command(&db, "limits")?;
        command(&db, "queue")?;
        refused(&db, PREPARE);
        assert_eq!(start(&db, 4)?, 2);
        assert_eq!(start(&db, 5)?, 3);
        assert_eq!(start(&db, 6)?, 3);

        assert_eq!(db.execute(CLOSE, [])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
        assert_eq!(db.execute(ACTIVATE, [])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
        command(&db, "queue")?;
        assert_eq!(db.execute(PREPARE, [])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
    }
    Ok(())
}

#[test]
fn the_lower_bound_is_historical_and_never_precedes_a_more_recent_withdrawal() -> Result<()> {
    let db = writer()?;
    for kind in [
        "download", "limits", "upload", "trackers", "limits", "files",
    ] {
        command(&db, kind)?;
    }
    assert_eq!(start(&db, 3)?, 2);
    assert_eq!(start(&db, 4)?, 3);
    assert_eq!(start(&db, 5)?, 4);
    assert_eq!(start(&db, 7)?, 6);
    assert_eq!(start(&db, 8)?, 6);
    Ok(())
}

#[test]
fn the_last_two_ceilings_cost_the_same_after_another_sixty_four_changes() -> Result<()> {
    let db = writer()?;
    let steps = |version: u64| -> Result<i32> {
        let mut query = db.prepare(
            "SELECT continuous_from FROM task_continuity WHERE task_id=1 AND control_version=?1",
        )?;
        assert_eq!(
            query.query_row([version], |row| row.get::<_, u64>(0))?,
            version - 1
        );
        assert_eq!(query.get_status(StatementStatus::FullscanStep), 0);
        Ok(query.get_status(StatementStatus::VmStep))
    };
    let change = || -> Result<()> {
        command(&db, "download")?;
        command(&db, "limits")
    };
    change()?;
    let first = steps(4)?;
    for _ in 0..32 {
        change()?;
    }
    assert_eq!(steps(68)?, first);
    assert_eq!(steps(4)?, first);
    Ok(())
}

#[test]
fn the_task_default_and_maximum_are_both_bounded_by_the_usable_total() -> Result<()> {
    for (setting, total, cap) in [
        ("limits", 500, 100),
        ("maximum", 500, 200),
        ("maximum", 151, 151),
    ] {
        let db = writer()?;
        command(&db, setting)?;
        db.execute("UPDATE network_policy SET network_version=3,requested_connections=500,connection_limit=?1",[total])?;
        let close = CLOSE.replace(
            "session_mask=0",
            "session_mask=0,network_version=3,requested_connections=500,connection_limit=?1",
        );
        assert_eq!(db.execute(&close, [total])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
        let grant = |value| {
            ACTIVATE.replace(
                "session_connections=8",
                &format!("session_connections={value}"),
            )
        };
        refused(&db, &grant(cap + 1));
        assert_eq!(db.execute(&grant(cap), [])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
        crate::network::validate(&db)?;
    }
    Ok(())
}

#[test]
fn activation_checks_each_task_ceiling_even_when_the_profile_grants_more() -> Result<()> {
    for (kind, dimension, ceiling) in [
        (
            "connections",
            "session_connections=8",
            "session_connections=7",
        ),
        (
            "download",
            "session_download=65536",
            "session_download=65535",
        ),
        ("upload", "session_upload=8192", "session_upload=8191"),
    ] {
        let db = writer()?;
        command(&db, kind)?;
        command(&db, "queue")?;
        assert_eq!(db.execute(CLOSE, [])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
        refused(&db, ACTIVATE);
        assert_eq!(db.execute(&ACTIVATE.replace(dimension, ceiling), [])?, 1);
        assert_eq!(db.execute(CONFIRM, [])?, 1);
        command(&db, "files")?;
        assert_eq!(db.execute(PREPARE, [])?, 1);
    }
    Ok(())
}

#[test]
fn an_edit_during_inspection_rejects_the_old_reply_and_still_allows_withdrawal() -> Result<()> {
    let db = writer()?;
    command(&db, "queue")?;
    assert_eq!(db.execute(PREPARE, [])?, 1);
    command(&db, "upload")?;
    refused(&db, CONFIRM);
    assert_eq!(
        db.execute(
            "UPDATE network_sessions SET phase='unverified',overlap_mask=0,
             overlap_connections=NULL,overlap_download=NULL,overlap_upload=NULL
             WHERE slot='latest'",
            []
        )?,
        1
    );
    refused(&db, CONFIRM);
    assert_eq!(db.execute(CLOSE, [])?, 1);
    // Ordinary progress changes the revision without revoking this reply.
    db.execute_batch(
        "UPDATE tasks SET revision=revision+1,updated_seq=updated_seq+1 WHERE task_id=1;
         UPDATE event_cursor SET high_water=high_water+1,retained_after=high_water+1;",
    )?;
    assert_eq!(db.execute(CONFIRM, [])?, 1);
    Ok(())
}
