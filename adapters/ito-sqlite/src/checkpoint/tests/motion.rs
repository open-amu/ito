//! An exited session cannot answer its last pause or resume. Only a restart
//! with fresh pins can retire it, and only with an already sealed snapshot.

use super::scope::for_restart;
use super::*;
use crate::{
    checkpoint::{validate, validate_sources, verify_shutdown},
    control,
};
use ito_domain::{ControlEffect, Desired};
use ito_ports::control::Pending;

fn interrupt(f: &Fixture, binding: Binding, kind: &str) -> Result<()> {
    f.db.execute(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state)
         VALUES(1,?1,?2,?3,'dispatching')",
        rusqlite::params![binding.attempt.execution.id.get(), binding.id.get(), kind],
    )?;
    let task = f.task()?;
    assert_eq!(
        control::pending(&f.db, f.history, binding)?,
        Some(Pending::Dispatching)
    );
    assert!(matches!(
        for_restart(&f.db, f.history, &task),
        Err(StoreError::StalePlan)
    ));
    control::recover(&f.db)?;
    assert!(matches!(
        control::pending(&f.db, f.history, binding)?,
        Some(Pending::Inspect { .. })
    ));
    Ok(())
}

fn transfer(f: &Fixture, saved: &Checkpoint) -> Result<()> {
    let task = f.task()?;
    let binding = saved.binding();
    assert!(matches!(
        scope::current(&f.db, f.history, &task),
        Err(StoreError::StalePlan)
    ));
    assert!(matches!(f.baseline(), Err(StoreError::StalePlan)));
    assert!(matches!(f.seal(2), Err(StoreError::StalePlan)));
    assert!(matches!(
        verify_shutdown(&f.db, f.history, &task, binding, saved.serial()),
        Err(StoreError::StalePlan)
    ));
    let group = for_restart(&f.db, f.history, &task)?;
    assert_eq!(group.load(&f.db, f.history, &task)?, *saved);
    assert_eq!(task, f.task()?);
    let (new, plan) = f.plan(saved)?;
    let tx = f.db.unchecked_transaction()?;
    assert!(matches!(
        restart::grant(&tx, f.history, &plan, &group.base, &[], None),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(task, f.task()?);
    restart::grant(&tx, f.history, &plan, &group.base, &group.payloads, None)?;
    tx.commit()?;
    f.bind(new)?;
    assert_ne!(new, binding);
    let next = f.task()?;
    assert_eq!(next.desired(), task.desired());
    assert_eq!(next.control_version(), task.control_version());
    assert!(next.rechecking());
    assert_eq!(next.checkpoint_serial(), None);
    assert_eq!(control::pending(&f.db, f.history, new)?, None);
    f.confirm()?;
    validate(&f.db)?;
    validate_sources(&f.db)
}

#[test]
fn an_interrupted_resume_after_the_first_recheck_can_transfer_only_the_sealed_picker() -> Result<()>
{
    let f = Fixture::running()?;
    let prior = f.seal(1)?;
    let binding = f.handoff(&prior)?;
    f.confirm()?;
    let saved = f.seal(1)?;
    assert_eq!(
        f.task()?.binding_action(binding),
        Some(ControlEffect::Resume)
    );
    interrupt(&f, binding, "resume")?;
    transfer(&f, &saved)
}

#[test]
fn a_pause_after_a_running_sample_does_not_require_the_dead_session_to_acknowledge_it() -> Result<()>
{
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    let binding = saved.binding();
    f.db.execute_batch(
        "UPDATE tasks SET desired='paused',control_version=control_version+1,
                          pause_requests=1,revision=revision+1,updated_seq=updated_seq+1;
         UPDATE event_cursor SET high_water=high_water+1;",
    )?;
    assert_eq!(f.task()?.desired(), Desired::Paused);
    assert_eq!(
        f.task()?.binding_action(binding),
        Some(ControlEffect::Pause)
    );
    interrupt(&f, binding, "pause")?;
    transfer(&f, &saved)
}

#[test]
fn an_inspection_without_a_seal_does_not_grant_restart_or_create_candidates() -> Result<()> {
    let f = Fixture::new()?;
    let task = f.task()?;
    let binding = task.writers().bindings().next().expect("bound");
    interrupt(&f, binding, "resume")?;
    assert!(matches!(
        for_restart(&f.db, f.history, &task),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(f.task()?, task);
    Ok(())
}

#[test]
fn a_control_acquired_after_preflight_is_rechecked_in_the_handoff_transaction() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    let task = f.task()?;
    let (_, plan) = f.plan(&saved)?;
    let group = for_restart(&f.db, f.history, &task)?;
    let original = restart::next_execution(&f.db, f.history)?;
    for control in [
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state)
         VALUES(1,4,7,'pause','dispatching')",
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,stop_attempt)
         VALUES(1,4,7,'stop','uncertain',1)",
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         VALUES(1,4,7,'select','uncertain',8,1)",
    ] {
        let tx = f.db.unchecked_transaction()?;
        tx.execute(control, [])?;
        assert!(matches!(
            restart::grant(&tx, f.history, &plan, &group.base, &group.payloads, None),
            Err(StoreError::StalePlan)
        ));
        assert_eq!(f.task()?, task);
        assert_eq!(restart::next_execution(&tx, f.history)?, original);
        tx.rollback()?;
    }
    Ok(())
}
