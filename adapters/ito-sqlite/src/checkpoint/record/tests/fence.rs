//! An old terminal observation can still supply hash candidates. Only a
//! matching resume history permits exact cross-writer accounting.

use super::*;

fn drain(f: &Fixture, serial: u64) -> Result<Checkpoint> {
    let snapshot = f.measured(serial, MeterBaseline::Drained);
    save(
        &f.db,
        f.history,
        f.download,
        &snapshot,
        &f.base,
        &f.payloads,
    )?;
    Ok(snapshot)
}

#[test]
fn a_resume_send_right_invalidates_the_previous_fence_before_any_reply() -> Result<()> {
    let f = Fixture::new();
    let first = drain(&f, 1)?;
    assert_eq!(f.load()?, first);
    let tx = f.db.unchecked_transaction()?;
    let send = "INSERT INTO control_actions VALUES(9,3,4,'resume','dispatching',NULL)";
    tx.execute(send, [])?;
    assert_eq!(f.load()?, f.snapshot(1));
    assert!(drain(&f, 2).is_err());
    tx.rollback()?;
    assert_eq!(f.load()?, first);
    f.db.execute(send, [])?;
    for state in ["uncertain", "applied"] {
        f.db.execute("UPDATE control_actions SET state=?1", [state])?;
        assert_eq!(f.load()?, f.snapshot(1));
    }
    let last = drain(&f, 2)?;
    assert_eq!(f.load()?, last);
    let watermark: u64 = f.db.query_row(
        "SELECT drained_after_resume FROM checkpoints WHERE serial=2",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(watermark, 9);
    // A missing resume record cannot prove uninterrupted custody.
    f.db.execute("DELETE FROM control_actions", [])?;
    assert_eq!(f.load()?, f.snapshot(1));
    Ok(())
}

#[test]
fn a_torn_head_or_a_modified_fence_cannot_upgrade_a_fallback_to_final() -> Result<()> {
    for damage in [
        "digest=zeroblob(32)",
        "drained_after_resume=1",
        "drained_after_resume=NULL",
    ] {
        let f = Fixture::new();
        drain(&f, 1)?;
        drain(&f, 2)?;
        f.db.execute(
            &format!("UPDATE checkpoints SET {damage} WHERE serial=2"),
            [],
        )?;
        assert_eq!(f.load()?, f.snapshot(1));
    }
    let f = Fixture::new();
    f.save(1)?;
    f.db.execute("UPDATE checkpoints SET drained_after_resume=0", [])?;
    assert!(matches!(f.load(), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_resume_for_another_writer_has_no_effect_on_a_drained_sample() -> Result<()> {
    let f = Fixture::new();
    let saved = drain(&f, 1)?;
    f.db.execute(
        "INSERT INTO control_actions VALUES(8,4,5,'resume','applied',NULL)",
        [],
    )?;
    assert_eq!(f.load()?, saved);
    Ok(())
}

#[test]
fn only_proven_non_execution_can_restore_the_original_fence_after_a_resume_grant() -> Result<()> {
    for state in ["unpublished", "not_applied"] {
        let f = Fixture::new();
        let closed = drain(&f, 1)?;
        f.db.execute(
            "INSERT INTO control_actions VALUES(9,3,4,'resume','dispatching',NULL)",
            [],
        )?;
        assert_eq!(f.load()?, f.snapshot(1));
        f.db.execute("UPDATE control_actions SET state=?1", [state])?;
        assert_eq!(f.load()?, closed);
    }
    Ok(())
}
