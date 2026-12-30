//! Lost replies are resolved on the same writer before the next report.

use super::*;
use crate::{commit::invalidation, writer::WriteConnection};

#[test]
fn simultaneous_reports_publish_one_revision_and_one_event_that_survives_reopen() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let (store, f, scope) = ready(&path)?;
    let task = f.task()?;
    let grant = grant(&store, &task, scope);
    let gate = std::sync::Barrier::new(2);
    let report = |piece| {
        gate.wait();
        store.invalidate_completion(scope, grant, damage_plan(&task, piece))
    };
    let answers = std::thread::scope(|threads| {
        let first = threads.spawn(|| report(1));
        let second = report(2);
        [first.join().expect("first report"), second]
    });
    assert!(answers.contains(&Ok(())) && answers.contains(&Err(StoreFailure::StalePlan)));
    store.close()?;
    let mode = OpenMode::Existing {
        profile: scope.profile,
        epoch: scope.epoch,
    };
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(f.task()?, task.invalidate_completion().expect("only one"));
    let count: u32 = f.db.query_row(
        "SELECT count(*) FROM events WHERE kind='checkpoint' AND creation='ready'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 1);
    drop(f);
    store.close()
}

#[test]
fn a_lost_reply_only_confirms_the_first_fresh_invalidation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let (store, f, scope) = ready(&path)?;
    let task = f.task()?;
    let file = grant(&store, &task, scope).file;
    let plan = damage_plan(&task, 1);
    store.close()?;
    let mut writer = WriteConnection::new(Connection::open(&path)?)?;
    for commit in [false, true] {
        let result = writer
            .checked_transaction(
                |db| invalidation::record(db, &task, file, &plan),
                |tx| {
                    if commit {
                        tx.commit()?;
                    } else {
                        tx.rollback()?;
                    }
                    Err(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                        None,
                    ))
                },
                invalidation::CHECK,
            )
            .map(|_| ())
            .map_err(StoreFailure::from);
        if commit {
            assert_eq!(result, Ok(()));
            assert_eq!(f.task()?, task.invalidate_completion().expect("withdrawn"));
        } else {
            assert_eq!(result, Err(StoreFailure::OutcomeUnknown));
            assert_eq!(f.task()?, task);
        }
    }
    assert!(matches!(
        writer.checked_transaction(
            |db| invalidation::record(db, &task, file, &plan),
            |tx| tx.commit(),
            invalidation::CHECK,
        ),
        Err(StoreError::StalePlan)
    ));
    Ok(())
}

#[test]
fn no_suppressed_write_can_publish_the_damage() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let (store, f, scope) = ready(&dir.path().join("profile.db"))?;
    let task = f.task()?;
    let grant = grant(&store, &task, scope);
    for change in [
        "INSERT ON completion_invalidations",
        "UPDATE OF completion ON tasks",
        "INSERT ON events",
    ] {
        f.db.execute_batch(&format!(
            "CREATE TRIGGER suppress BEFORE {change} BEGIN SELECT RAISE(IGNORE); END"
        ))?;
        assert_eq!(
            store.invalidate_completion(scope, grant, damage_plan(&task, 1)),
            Err(StoreFailure::Corrupt)
        );
        assert_eq!(f.task()?, task);
        assert!(
            !f.db
                .prepare("SELECT 1 FROM completion_invalidations")?
                .exists([])?
        );
        f.db.execute_batch("DROP TRIGGER suppress")?;
    }
    assert_eq!(
        store.invalidate_completion(scope, grant, damage_plan(&task, 1)),
        Ok(())
    );
    drop(f);
    store.close()
}
