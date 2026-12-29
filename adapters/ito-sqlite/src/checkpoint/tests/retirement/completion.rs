//! The meter can survive a changed choice. Without the old events the
//! selection history must still explain every inherited completion.

use super::*;
use ito_domain::Completion;

fn rejects_old_result(f: &Fixture) -> Result<()> {
    let before = f.task()?;
    assert_eq!(before.recorded_progress(), None);
    f.db.execute("DELETE FROM events", [])?;
    let damage =
        "UPDATE tasks SET completion='wanted_only',verified_bytes=4,wanted_bytes=4 WHERE task_id=1";
    assert!(f.db.execute(damage, []).is_err());
    let tx = f.db.unchecked_transaction()?;
    tx.execute("DROP TRIGGER guard_completion", [])?;
    assert_eq!(tx.execute(damage, [])?, 1);
    assert!(matches!(
        projection::completion::validate(&tx),
        Err(StoreError::Corrupt)
    ));
    tx.rollback()?;
    assert_eq!(f.task()?, before);
    projection::completion::validate(&f.db)
}

#[test]
fn a_pending_choice_cannot_inherit_the_old_meter_result_after_event_pruning() -> Result<()> {
    let f = Fixture::new()?;
    f.seal(1)?;
    f.request_replacement()?;
    retire(&f)?;
    rejects_old_result(&f)
}

#[test]
fn confirming_another_choice_without_sealing_it_cannot_reuse_an_older_seal() -> Result<()> {
    let f = Fixture::running()?;
    f.seal(1)?;
    f.replace()?;
    let ready = retire(&f)?;
    f.bind(dispatch(&f, &ready)?)?;
    f.confirm()?;
    retire(&f)?;
    rejects_old_result(&f)
}

#[test]
fn changing_an_intermediate_choice_breaks_the_chain_even_after_another_retirement() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    let binding = f.handoff(&saved)?;
    let key = f.task()?.selection().expect("inherited").key();
    commit::selection_unpinned(&f.db, binding, key)?;
    f.replace()?;
    let ready = retire(&f)?;
    f.bind(dispatch(&f, &ready)?)?;
    f.confirm()?;
    retire(&f)?;
    rejects_old_result(&f)
}

#[test]
fn repeated_retirement_before_priority_readback_keeps_only_the_inherited_result() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    f.handoff(&saved)?;
    for _ in 0..3 {
        let prior = f.task()?;
        assert_eq!(prior.confirmed_selection(), None);
        let ready = retire(&f)?;
        assert_eq!(ready.completion(), Some(Completion::WantedOnly));
        assert_eq!(ready.control_version(), prior.control_version());
        assert_eq!(ready.selection(), prior.selection());
        assert_eq!(ready.confirmed_selection(), None);
        assert!(
            f.db.prepare(
                "SELECT 1 FROM events e JOIN tasks t ON t.updated_seq=e.seq
             WHERE e.kind='retire' AND e.completion='wanted_only' AND e.selection_version=1",
            )?
            .exists([])?
        );
        f.db.execute("DELETE FROM events", [])?;
        assert_eq!(f.task()?, ready);
        projection::completion::validate(&f.db)?;
        f.bind(dispatch(&f, &ready)?)?;
    }
    f.confirm()?;
    assert_eq!(f.task()?.completion(), Some(Completion::WantedOnly));
    assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    projection::completion::validate(&f.db)
}

#[test]
fn a_refused_inherited_choice_cannot_recover_the_result_from_the_meter() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    let binding = f.handoff(&saved)?;
    let key = f.task()?.selection().expect("inherited").key();
    commit::selection_unpinned(&f.db, binding, key)?;
    assert_eq!(f.task()?.selection(), None);
    rejects_old_result(&f)
}

#[test]
fn a_retired_unfinished_choice_keeps_only_the_bytes_explained_by_its_original_seal() -> Result<()> {
    let f = Fixture::running()?;
    f.replace()?;
    let saved = f.seal_verified(1, vec![false, true, false])?;
    let progress = saved.progress().expect("one of two pieces");
    assert_eq!((progress.verified_bytes(), progress.wanted_bytes()), (4, 5));
    let ready = retire(&f)?;
    assert_eq!(ready.progress(), Some(progress));
    f.bind(dispatch(&f, &ready)?)?;
    f.confirm()?;
    f.db.execute("DELETE FROM events", [])?;
    assert_eq!(f.task()?.progress(), Some(progress));
    assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    let damage = "UPDATE tasks SET verified_bytes=3";
    assert!(f.db.execute(damage, []).is_err());
    f.db.execute("DROP TRIGGER guard_completion", [])?;
    assert_eq!(f.db.execute(damage, [])?, 1);
    assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_fallback_meter_cannot_restore_the_result_of_a_later_seal() -> Result<()> {
    let f = Fixture::running()?;
    let fallback = f.seal_verified(1, vec![false; 3])?;
    f.seal(2)?;
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )?;
    let task = f.task()?;
    let group = scope::for_restart(&f.db, f.history, &task)?;
    assert_eq!(group.load(&f.db, f.history, &task)?, fallback);
    f.handoff(&fallback)?;
    f.confirm()?;
    retire(&f)?;
    rejects_old_result(&f)
}

#[test]
fn retiring_after_a_refusal_preserves_the_confirmed_choice_and_its_result() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    f.request_replacement()?;
    let key = f.task()?.selection().expect("pending").key();
    commit::selection_unpinned(&f.db, saved.binding(), key)?;
    let ready = retire(&f)?;
    assert_eq!(ready.completion(), Some(Completion::WantedOnly));
    f.db.execute("DELETE FROM events", [])?;
    assert_eq!(f.task()?, ready);
    projection::completion::validate(&f.db)?;
    f.bind(dispatch(&f, &ready)?)?;
    f.confirm()?;
    assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    assert_eq!(f.task()?.completion(), ready.completion());
    projection::completion::validate(&f.db)
}

#[test]
fn repeated_retirements_during_recheck_keep_the_seal_across_local_version_changes() -> Result<()> {
    let f = Fixture::running()?;
    f.replace()?;
    let saved = f.seal_verified(1, vec![true; 3])?;
    assert_eq!(saved.selection().selection_version().get(), 2);
    f.handoff(&saved)?;
    f.confirm()?;
    for _ in 0..3 {
        let prior = f.task()?;
        assert!(prior.rechecking());
        let ready = retire(&f)?;
        assert_eq!(ready.completion(), Some(Completion::AllVerified));
        assert_eq!(
            ready
                .latest_selection()
                .expect("choice")
                .selection_version
                .get(),
            1
        );
        assert_eq!(ready.revision().get(), prior.revision().get() + 1);
        assert!(
            f.db.prepare(
                "SELECT 1 FROM events e JOIN tasks t ON t.updated_seq=e.seq
              WHERE e.kind='retire' AND e.completion='all_verified' AND e.selection_version=1",
            )?
            .exists([])?
        );
        f.db.execute("DELETE FROM events", [])?;
        assert_eq!(f.task()?, ready);
        projection::completion::validate(&f.db)?;
        f.bind(dispatch(&f, &ready)?)?;
        f.confirm()?;
        assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    }
    projection::completion::validate(&f.db)
}
