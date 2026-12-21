//! A changed choice may use earlier traffic counters but can never
//! borrow its candidate bits. Exercise both sides of an execution handoff.

use super::*;
use crate::checkpoint::baseline::load;

#[test]
fn changing_files_preserves_only_the_verified_traffic_baseline() -> Result<()> {
    let f = Fixture::new()?;
    assert_eq!(f.baseline()?, None);
    let first = f.seal(1)?;
    f.replace()?;
    let task = f.task()?;
    let current = scope::current(&f.db, f.history, &task)?;
    assert!(matches!(
        current.load(&f.db, f.history, &task),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(f.baseline()?.as_ref(), Some(first.stats()));
    let second = f.seal(2)?;
    assert_eq!(f.baseline()?.as_ref(), Some(second.stats()));
    Ok(())
}

#[test]
fn a_new_selection_after_a_recheck_keeps_the_gap_and_does_not_recredit_old_bytes() -> Result<()> {
    let f = Fixture::new()?;
    let first = f.seal(1)?;
    let binding = f.handoff(&first)?;
    f.confirm()?;
    let checked = f.seal(1)?;
    assert_eq!(checked.stats().downloaded_bytes(), 2);
    f.replace()?;
    assert_eq!(f.baseline()?.as_ref(), Some(checked.stats()));
    let next = f.seal(2)?;
    assert_eq!(next.stats().last_sample().binding, binding);
    assert_eq!(next.stats().downloaded_bytes(), 3);
    assert_eq!(next.stats().gaps(), checked.stats().gaps());
    assert!(!next.stats().is_complete());
    Ok(())
}

#[test]
fn changes_do_not_hide_a_damaged_baseline_or_authorize_a_stale_projection() -> Result<()> {
    let f = Fixture::new()?;
    let first = f.seal(1)?;
    let old = f.task()?;
    f.seal(2)?;
    f.replace()?;
    assert!(matches!(
        load(&f.db, f.history, &old),
        Err(StoreError::StalePlan)
    ));
    f.db.execute(
        "UPDATE checkpoints SET counters=zeroblob(49) WHERE serial=2",
        [],
    )?;
    assert_eq!(f.baseline()?.as_ref(), Some(first.stats()));
    f.db.execute(
        "UPDATE checkpoints SET context=zeroblob(32) WHERE serial=1",
        [],
    )?;
    assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_handoff_uses_the_named_serial_even_after_repairing_an_unrelated_newer_row() -> Result<()> {
    let f = Fixture::new()?;
    let first = f.seal(1)?;
    f.seal(2)?;
    let digest: Vec<u8> =
        f.db.query_row("SELECT digest FROM checkpoints WHERE serial=2", [], |row| {
            row.get(0)
        })?;
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )?;
    f.handoff(&first)?;
    f.confirm()?;
    f.db.execute("UPDATE checkpoints SET digest=?1 WHERE serial=2", [digest])?;
    assert_eq!(f.baseline()?.as_ref(), Some(first.stats()));
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=1",
        [],
    )?;
    assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn rejecting_the_inherited_choice_preserves_the_origin_and_marks_the_new_interval_unknown()
-> Result<()> {
    let f = Fixture::new()?;
    let first = f.seal(1)?;
    let binding = f.handoff(&first)?;
    let key = f.task()?.selection().expect("inherited").key();
    commit::selection_unpinned(&f.db, binding, key)?;
    f.replace()?;
    assert_eq!(f.baseline()?.as_ref(), Some(first.stats()));
    let new = f.seal(1)?;
    assert_eq!(new.stats().last_sample().binding, binding);
    assert_eq!(new.stats().downloaded_bytes(), 2);
    assert!(!new.stats().is_complete());
    Ok(())
}

#[test]
fn successive_restarts_accumulate_each_generation_once_and_never_close_the_gap() -> Result<()> {
    let f = Fixture::new()?;
    let mut latest = f.seal(1)?;
    for generation in 2..=5 {
        let binding = f.handoff(&latest)?;
        f.confirm()?;
        assert_eq!(f.baseline()?.as_ref(), Some(latest.stats()));
        latest = f.seal(1)?;
        assert_eq!(latest.stats().last_sample().binding, binding);
        assert_eq!(latest.stats().last_sample().downloaded_bytes, 1);
        assert_eq!(latest.stats().downloaded_bytes(), generation);
        let gaps = latest.stats().gaps();
        assert!(gaps.download && gaps.upload && gaps.active);
        crate::checkpoint::validate(&f.db)?;
    }
    Ok(())
}
