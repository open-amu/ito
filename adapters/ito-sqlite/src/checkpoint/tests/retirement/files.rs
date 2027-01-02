//! Check membership and per-file counts against the effective head,
//! including when neither a local layout nor a binding exists yet.

use super::*;
use ito_domain::{FileId, FileProgress};

fn check(f: &Fixture, file: u64, verified_bytes: Option<u64>) -> Result<()> {
    let before = f.task()?;
    let changes = f.db.total_changes();
    let rows = checkpoint::file_progress(&f.db, f.history, &before)?;
    assert_eq!(
        &*rows,
        &[FileProgress {
            file_id: FileId::new(file).expect("file"),
            verified_bytes,
        }]
    );
    assert_eq!(f.db.total_changes(), changes);
    assert_eq!(f.task()?, before);
    Ok(())
}

#[test]
fn a_refusal_restores_the_confirmed_files_and_their_exact_seal() -> Result<()> {
    let f = Fixture::new()?;
    check(&f, 11, None)?;
    let saved = f.seal(1)?;
    check(&f, 11, Some(3))?;
    f.request_replacement()?;
    check(&f, 12, None)?;
    let pending = f.task()?.selection().expect("pending replacement").key();
    commit::selection_unpinned(&f.db, saved.binding(), pending)?;
    check(&f, 11, Some(3))?;
    retire(&f)?;
    check(&f, 11, Some(3))
}

#[test]
fn a_new_selection_hides_the_meter_even_after_retirement_and_dispatch() -> Result<()> {
    let f = Fixture::running()?;
    f.seal(1)?;
    f.request_replacement()?;
    let ready = retire(&f)?;
    check(&f, 12, None)?;
    let binding = dispatch(&f, &ready)?;
    check(&f, 12, None)?;
    f.bind(binding)?;
    f.confirm()?;
    check(&f, 12, None)?;
    f.seal_verified(1, vec![false; 3])?;
    check(&f, 12, Some(0))
}

#[test]
fn a_file_keeps_the_original_seal_across_a_restart_grant_and_multiple_handoffs() -> Result<()> {
    let f = Fixture::running()?;
    f.replace()?;
    let previous = f.seal_verified(1, vec![false, true, false])?;
    check(&f, 12, Some(4))?;
    let binding = f.grant(&previous)?;
    check(&f, 12, Some(4))?;
    f.bind(binding)?;
    check(&f, 12, Some(4))?;
    for _ in 0..2 {
        let ready = retire(&f)?;
        f.db.execute("DELETE FROM events", [])?;
        check(&f, 12, Some(4))?;
        let writer = dispatch(&f, &ready)?;
        check(&f, 12, Some(4))?;
        f.bind(writer)?;
        f.confirm()?;
        check(&f, 12, Some(4))?;
    }
    f.seal_verified(1, vec![false, false, true])?;
    check(&f, 12, Some(1))
}

#[test]
fn a_damaged_head_cannot_publish_the_previous_slots_file_counts() -> Result<()> {
    let f = Fixture::running()?;
    let older = f.seal(1)?;
    f.seal_verified(2, vec![false; 3])?;
    check(&f, 11, Some(0))?;
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )?;
    assert!(matches!(
        checkpoint::file_progress(&f.db, f.history, &f.task()?),
        Err(StoreError::Corrupt)
    ));
    // The prior slot is a legitimate counter baseline on restart. It
    // cannot turn unknown coverage into the three bytes it once verified.
    f.handoff(&older)?;
    check(&f, 11, None)?;
    f.confirm()?;
    check(&f, 11, None)?;
    retire(&f)?;
    check(&f, 11, None)
}

#[test]
fn refusing_the_inherited_default_leaves_no_selected_file() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    let binding = f.handoff(&saved)?;
    check(&f, 11, Some(3))?;
    let pending = f.task()?.selection().expect("inherited").key();
    commit::selection_unpinned(&f.db, binding, pending)?;
    let refused = f.task()?;
    assert!(refused.latest_selection().is_some());
    assert_eq!(refused.selection(), None);
    assert!(checkpoint::file_progress(&f.db, f.history, &refused)?.is_empty());
    Ok(())
}

#[test]
fn a_retired_writer_keeps_qualified_totals_after_a_new_choice_without_new_bits() -> Result<()> {
    let f = Fixture::running()?;
    let saved = f.seal(1)?;
    // Without a live registration there is no proof that a writer whose
    // last seal was open accounted for the entire tail before a crash.
    let lower = saved.stats().clone().with_gap().totals();
    assert_eq!(
        checkpoint::files::totals(&f.db, f.history, &f.task()?, &[])?,
        Some(lower)
    );
    let session = f.task()?.execution().session;
    assert_eq!(
        checkpoint::files::totals(&f.db, f.history, &f.task()?, &[session])?,
        Some(saved.stats().totals())
    );
    f.request_replacement()?;
    let ready = retire(&f)?;
    assert_eq!(ready.progress(), None);
    let expected = saved.stats().clone().with_gap().totals();
    assert_eq!(expected.ratio(), None);
    let query = || {
        checkpoint::files::totals(
            &f.db,
            f.history,
            &ready,
            &[ready.execution().session, session],
        )
    };
    let changes = f.db.total_changes();
    assert_eq!(query()?, Some(expected));
    assert_eq!(f.db.total_changes(), changes);
    f.db.execute("UPDATE checkpoints SET counters=zeroblob(49)", [])?;
    assert!(matches!(query(), Err(StoreError::Corrupt)));
    Ok(())
}
