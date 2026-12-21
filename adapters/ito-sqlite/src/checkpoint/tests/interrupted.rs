//! An interrupted recheck transfers ownership again without an invented
//! sample. Each new grant must resolve the same immutable origin.

use super::*;
use crate::checkpoint::{origin, validate, validate_sources};
use ito_domain::{ControlEffect, Desired};

fn candidates(f: &Fixture) -> Result<Checkpoint> {
    let task = f.task()?;
    let group = scope::current(&f.db, f.history, &task)?;
    origin::candidates(&f.db, f.history, &task, &group)
}

#[test]
fn repeated_crashes_preserve_the_origin_choice_serial_and_every_payload_claim() -> Result<()> {
    for f in [Fixture::running()?, Fixture::new()?] {
        f.replace()?;
        let live = f.task()?;
        f.seal(1)?;
        let source = f.seal(2)?;
        let saved = f.task()?;
        assert_eq!(saved.writers(), live.writers());
        assert_eq!(saved.control_version(), live.control_version());
        assert_eq!(saved.desired(), live.desired());
        assert_eq!(saved.revision().get(), live.revision().get() + 2);
        for generation in 2..=6 {
            let writer = f.handoff(&source)?;
            f.confirm()?;
            let fresh = f.task()?;
            assert_eq!(fresh.execution().generation.get(), generation);
            assert_eq!(fresh.desired(), live.desired());
            assert_eq!(fresh.control_version(), live.control_version());
            assert_eq!(fresh.writers().binding_paused(writer), Some(true));
            assert_eq!(fresh.binding_action(writer), None);
            assert_eq!(fresh.checkpoint_serial(), None);
            assert!(fresh.rechecking());
            assert_eq!(candidates(&f)?, source);
            assert_eq!(f.baseline()?.as_ref(), Some(source.stats()));
            let owner = fresh.execution().id.get();
            assert!(
                f.db.prepare(
                    "SELECT 1 FROM restart_sources WHERE execution_id=?1 AND source=4
                  AND selection_version=2 AND serial=2
                  AND (SELECT count(*) FROM checkpoints)=2
                  AND (SELECT count(*) FROM payload_claims WHERE execution_id=?1)=2
                  AND (SELECT count(*) FROM file_claims WHERE execution_id=?1)=1",
                )?
                .exists([owner])?
            );
            validate(&f.db)?;
            validate_sources(&f.db)?;
            crate::selection::validate(&f.db)?;
            f.db.execute("DELETE FROM events", [])?;
            assert_eq!(fresh, f.task()?);
        }
        let checked = f.seal(1)?;
        assert_eq!(checked.stats().downloaded_bytes(), 3);
        assert!(!checked.stats().is_complete());
        let task = f.task()?;
        assert!(!task.rechecking());
        let expected = (live.desired() == Desired::Run).then_some(ControlEffect::Resume);
        assert_eq!(task.binding_action(checked.binding()), expected);
        f.handoff(&checked)?;
        f.confirm()?;
        assert_eq!(candidates(&f)?, checked);
        validate_sources(&f.db)?;
    }
    Ok(())
}

#[test]
fn a_recheck_cannot_replace_its_exact_source_or_authorize_it_under_a_new_epoch() -> Result<()> {
    let f = Fixture::running()?;
    let first = f.seal(1)?;
    let latest = f.seal(2)?;
    f.handoff(&latest)?;
    f.confirm()?;
    let prior = f.task()?;
    let tx = f.db.unchecked_transaction()?;
    assert!(f.grant(&first).is_err());
    tx.rollback()?;
    assert_eq!(f.task()?, prior);
    f.handoff(&latest)?;
    f.confirm()?;
    assert!(
        f.db.execute("DELETE FROM checkpoints WHERE serial=2", [])
            .is_err()
    );
    let current = f.task()?;
    let group = scope::current(&f.db, f.history, &current)?;
    let restored = History {
        epoch: StoreEpoch::new(2).expect("epoch"),
        ..f.history
    };
    assert!(matches!(
        origin::candidates(&f.db, restored, &current, &group),
        Err(StoreError::StalePlan)
    ));
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )?;
    assert!(matches!(candidates(&f), Err(StoreError::Corrupt)));
    assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn preflight_rejects_a_redirected_edge_or_a_modified_dispatch_intent() -> Result<()> {
    let f = Fixture::running()?;
    let source = f.seal(1)?;
    for _ in 0..2 {
        f.handoff(&source)?;
        f.confirm()?;
    }
    for (guard, change) in [
        (
            "protect_restart_update",
            "UPDATE restarts SET checkpoint_execution=origin WHERE origin!=4",
        ),
        (
            "immutable_restart_intent",
            "UPDATE attempts SET restart_intent='paused' WHERE generation=3",
        ),
    ] {
        let tx = f.db.unchecked_transaction()?;
        assert!(tx.execute(change, []).is_err());
        tx.execute_batch(&format!("DROP TRIGGER {guard}; {change}"))?;
        assert!(matches!(validate_sources(&tx), Err(StoreError::Corrupt)));
        tx.rollback()?;
        validate_sources(&f.db)?;
    }
    Ok(())
}
