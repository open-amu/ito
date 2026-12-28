//! Retire candidate bitmaps only after the replacement publishes its own
//! sample. The handoff receipt and accounting history remain immutable.

use super::*;
use crate::checkpoint::{validate, validate_sources};

fn rows(f: &Fixture) -> Result<Vec<(u64, u64)>> {
    let mut query =
        f.db.prepare("SELECT execution_id,serial FROM checkpoints ORDER BY execution_id,serial")?;
    Ok(query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn publish(f: &Fixture, serial: u64) -> Result<Checkpoint> {
    let tx = f.db.unchecked_transaction()?;
    let saved = f.seal(serial)?;
    tx.commit()?;
    Ok(saved)
}

fn protected(f: &Fixture, source: &Checkpoint) -> Result<()> {
    let key = [
        source.binding().attempt.execution.id.get(),
        source.serial().get(),
    ];
    assert!(
        f.db.execute(
            "DELETE FROM checkpoints WHERE execution_id=?1 AND serial=?2",
            key
        )
        .is_err()
    );
    assert_eq!(f.task()?.checkpoint_serial(), None);
    assert_eq!(f.baseline()?.as_ref(), Some(source.stats()));
    validate(&f.db)?;
    validate_sources(&f.db)
}

#[test]
fn each_first_publication_reclaims_the_old_slots_without_erasing_grants_or_traffic() -> Result<()> {
    for f in [Fixture::running()?, Fixture::new()?] {
        let mut head = publish(&f, 1)?;
        for generation in 1..=8 {
            let owner = f.task()?.execution().id.get();
            assert_eq!(rows(&f)?, [(owner, 1)]);
            assert_eq!(head.stats().downloaded_bytes(), 3 * (generation - 1) + 1);
            publish(&f, 2)?;
            let source = publish(&f, 3)?;
            assert_eq!(rows(&f)?, [(owner, 2), (owner, 3)]);
            f.handoff(&source)?;
            f.confirm()?;
            protected(&f, &source)?;
            let before = f.task()?;
            head = publish(&f, 1)?;
            let active = f.task()?;
            assert_eq!(rows(&f)?, [(active.execution().id.get(), 1)]);
            assert_eq!(active.revision().get(), before.revision().get() + 1);
            assert_eq!(active.control_version(), before.control_version());
            assert_eq!(active.desired(), before.desired());
            assert_eq!(active.checkpoint_serial(), Some(head.serial()));
            assert_eq!(f.baseline()?.as_ref(), Some(head.stats()));
            assert!(
                f.db.prepare(
                    "SELECT 1 WHERE (SELECT count(*) FROM restarts)=?1
                    AND (SELECT count(*) FROM events WHERE kind='checkpoint')=3*?1+1
                    AND (SELECT count(*) FROM events WHERE kind='restart')=?1
                    AND (SELECT count(*) FROM claims WHERE execution_id=?2)=1"
                )?
                .exists([generation, active.execution().id.get()])?
            );
            validate(&f.db)?;
            validate_sources(&f.db)?;
        }
    }
    Ok(())
}

#[test]
fn an_interrupted_recheck_keeps_its_exact_ancestor_until_the_first_committed_sample() -> Result<()>
{
    let f = Fixture::running()?;
    f.replace()?;
    publish(&f, 1)?;
    let source = publish(&f, 2)?;
    for _ in 0..4 {
        f.handoff(&source)?;
        f.confirm()?;
        protected(&f, &source)?;
        assert_eq!(rows(&f)?, [(4, 1), (4, 2)]);
    }
    let before = f.task()?;
    let tx = f.db.unchecked_transaction()?;
    let staged = f.seal(1)?;
    assert_eq!(rows(&f)?, [(before.execution().id.get(), 1)]);
    assert_eq!(f.baseline()?.as_ref(), Some(staged.stats()));
    tx.rollback()?;
    assert_eq!(f.task()?, before);
    assert_eq!(rows(&f)?, [(4, 1), (4, 2)]);
    protected(&f, &source)?;
    assert_eq!(publish(&f, 1)?, staged);
    assert_eq!(rows(&f)?, [(before.execution().id.get(), 1)]);
    validate_sources(&f.db)
}

#[test]
fn rejecting_the_inherited_choice_keeps_the_source_until_reselection_has_its_own_baseline()
-> Result<()> {
    let f = Fixture::new()?;
    let source = publish(&f, 1)?;
    let binding = f.handoff(&source)?;
    let key = f.task()?.selection().expect("inherited").key();
    commit::selection_unpinned(&f.db, binding, key)?;
    f.replace()?;
    assert!(f.task()?.rechecking());
    protected(&f, &source)?;
    let saved = publish(&f, 1)?;
    assert!(!f.task()?.rechecking());
    assert_eq!(rows(&f)?, [(binding.attempt.execution.id.get(), 1)]);
    assert_eq!(saved.stats().downloaded_bytes(), 2);
    assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    validate_sources(&f.db)
}

#[test]
fn partial_writes_and_failed_events_roll_back_source_collection_and_the_new_projection()
-> Result<()> {
    let f = Fixture::new()?;
    publish(&f, 1)?;
    let source = publish(&f, 2)?;
    f.handoff(&source)?;
    f.confirm()?;
    let before = f.task()?;
    let events = || {
        f.db.query_row("SELECT high_water FROM event_cursor", [], |r| {
            r.get::<_, u64>(0)
        })
    };
    let cursor = events()?;
    for fault in [
        "BEFORE INSERT ON events WHEN NEW.kind='checkpoint'",
        "BEFORE INSERT ON checkpoints",
        "BEFORE DELETE ON checkpoints WHEN OLD.execution_id=4 AND OLD.serial=1",
    ] {
        f.db.execute_batch(&format!(
            "CREATE TEMP TRIGGER suppress {fault} BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        assert!(publish(&f, 1).is_err(), "{fault}");
        f.db.execute_batch("DROP TRIGGER temp.suppress")?;
        assert_eq!(events()?, cursor);
        assert_eq!(f.task()?, before);
        assert_eq!(rows(&f)?, [(4, 1), (4, 2)]);
        protected(&f, &source)?;
    }
    publish(&f, 1)?;
    assert_eq!(events()?, cursor + 1);
    assert_eq!(rows(&f)?, [(before.execution().id.get(), 1)]);
    validate_sources(&f.db)
}
