//! A selection can hide its writer's result temporarily. A valid digest
//! cannot cover a mismatched result, even when an older slot still exists.

use super::*;
use ito_domain::Completion;

#[test]
fn a_declined_live_choice_exposes_the_original_result_again() -> Result<()> {
    let fixture = Fixture::new()?;
    let saved = fixture.seal(1)?;
    let prior = fixture.task()?;
    assert_eq!(prior.completion(), Some(Completion::WantedOnly));
    fixture.request_replacement()?;
    let replacement = fixture.task()?;
    assert_eq!(replacement.completion(), None);
    assert_eq!(
        replacement.recorded_completion(),
        prior.recorded_completion()
    );
    let key = replacement.selection().expect("pending selection").key();
    commit::selection_unpinned(&fixture.db, saved.binding(), key)?;
    let after = fixture.task()?;
    assert_eq!(after.completion(), prior.completion());
    assert_eq!(after.checkpoint_serial(), prior.checkpoint_serial());
    assert_eq!(after.revision().get(), replacement.revision().get() + 1);
    assert!(
        fixture
            .db
            .prepare(
                "SELECT 1 FROM events
                 WHERE kind='selection_rejected' AND completion='wanted_only'
                   AND selection_version=1 AND rejected_version=2"
            )?
            .exists([])?
    );
    Ok(())
}

#[test]
fn a_replacement_rechecks_the_inherited_record_and_replaces_it_at_the_first_seal() -> Result<()> {
    let fixture = Fixture::new()?;
    let saved = fixture.seal(1)?;
    fixture.handoff(&saved)?;
    let inherited = fixture.task()?;
    assert_eq!(
        inherited.recorded_completion(),
        Some((Completion::WantedOnly, None))
    );
    fixture.confirm()?;
    let rechecking = fixture.task()?;
    assert!(rechecking.rechecking());
    assert_eq!(rechecking.completion(), Some(Completion::WantedOnly));
    assert_eq!(fixture.baseline()?.as_ref(), Some(saved.stats()));
    let fresh = fixture.seal_verified(1, vec![false; 3])?;
    let task = fixture.task()?;
    assert_eq!(
        task.recorded_completion(),
        Some((
            Completion::Incomplete,
            Some(fresh.selection().selection_version())
        ))
    );
    fixture.replace()?;
    assert_eq!(fixture.task()?.completion(), None);
    fixture.seal_verified(2, vec![true; 3])?;
    let changed = fixture.task()?;
    assert_eq!(changed.completion(), Some(Completion::AllVerified));
    assert_eq!(
        changed.checkpoint_serial().map(CheckpointSerial::get),
        Some(2)
    );
    projection::completion::validate(&fixture.db)
}

#[test]
fn a_valid_head_bitmap_cannot_hide_a_damaged_completion_or_trigger_fallback() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.seal(1)?;
    let head = fixture.seal(2)?;
    fixture
        .db
        .execute("UPDATE tasks SET completion='incomplete'", [])?;
    let damaged = fixture.task()?;
    let group = scope::current(&fixture.db, fixture.history, &damaged)?;
    assert!(matches!(
        record::exact(
            &fixture.db,
            fixture.history,
            &damaged,
            &group,
            head.serial()
        ),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(
        group.load(&fixture.db, fixture.history, &damaged),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(fixture.baseline(), Err(StoreError::Corrupt)));
    assert!(matches!(
        projection::completion::validate(&fixture.db),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn fallback_after_a_torn_head_does_not_carry_its_later_completion() -> Result<()> {
    let fixture = Fixture::new()?;
    let previous = fixture.seal_verified(1, vec![false; 3])?;
    fixture.seal_verified(2, vec![true; 3])?;
    let task = fixture.task()?;
    assert_eq!(task.completion(), Some(Completion::AllVerified));
    fixture.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )?;
    let group = scope::for_restart(&fixture.db, fixture.history, &task)?;
    assert_eq!(group.load(&fixture.db, fixture.history, &task)?, previous);
    fixture.handoff(&previous)?;
    fixture.confirm()?;
    assert_eq!(fixture.task()?.recorded_completion(), None);
    assert_eq!(fixture.baseline()?.as_ref(), Some(previous.stats()));
    projection::completion::validate(&fixture.db)
}
