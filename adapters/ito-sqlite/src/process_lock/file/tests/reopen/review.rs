//! Make only the first observation inconclusive. Confirmation must inspect
//! the real prior process while the original group is still claimed.

mod release;

use super::*;
use ito_ports::acceptance::PrincipalId;
use ito_process_sys::OwnerState;

fn uncertain(path: &Path) -> Result<(SqliteStore, ProcessLock)> {
    let owner = crate::writer::lock(path)?;
    let reservation = reserve_inspecting(path, true, |file| {
        record::Record::observe(file, |_| OwnerState::Unknown, || None)
    })?
    .expect("managed lock");
    let (profile, epoch) = crate::authority::identity(&rusqlite::Connection::open(path)?)?;
    let db = crate::open::writer(path, crate::OpenMode::Existing { profile, epoch })?;
    let mut store = SqliteStore::launch(
        path,
        db,
        owner,
        ito_ports::store::History { profile, epoch },
        true,
        Fixed,
    )?;
    let lock = reservation
        .activate(path, &mut store, true)?
        .expect("managed activation");
    Ok((store, lock))
}

fn count(store: &SqliteStore) -> Result<u64> {
    store.read(|db| Ok(db.query_row("SELECT count(*) FROM exit_reviews", [], |r| r.get(0))?))
}

fn original_task(store: &SqliteStore) -> Result<ito_domain::TaskId> {
    store.read(|db| {
        let raw = db.query_row("SELECT task_id FROM tasks", [], |row| row.get(0))?;
        ito_domain::TaskId::new(raw).ok_or(StoreError::Corrupt)
    })
}

pub(super) fn confirm(path: &Path) -> Result<()> {
    let (store, _lock) = uncertain(path)?;
    let scope = store.authorize(PrincipalId::new(1).expect("owner"))?;
    let review = store
        .exit_review(scope, original_task(&store)?)?
        .expect("pending");
    store.verify_exit(scope, review)?;
    panic!("missed review cut");
}

#[test]
fn killing_the_confirming_process_preserves_only_a_committed_diagnostic() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for (cut, rows) in [("cut-before-review", 0), ("cut-after-review", 1)] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("review.db");
        killed(&path, "", || Ok(()))?;
        killed(&path, cut, || Ok(()))?;
        for _ in 0..2 {
            let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
            let scope = store.authorize(PrincipalId::new(1).expect("owner"))?;
            assert_eq!(count(&store)?, rows);
            assert!(!proof(&store, &lock)?);
            let log = store.exit_review(scope, original_task(&store)?)?;
            assert_eq!(
                log.and_then(|r| r.verified_at),
                (rows == 1).then_some(1_800_000_000)
            );
            let held: bool = store.read(|db| {
                Ok(db.query_row(
                    "SELECT count(*)=1 FROM claims JOIN bindings USING(execution_id) WHERE active=1",
                    [],
                    |r| r.get(0),
                )?)
            })?;
            assert!(held);
            store.close()?;
            lock.cancel_startup()?;
        }
    }
    Ok(())
}

#[test]
fn an_unobservable_holder_must_actually_exit_before_a_review_can_supply_proof() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for alive in [true, false] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("question.db");
        let check = || -> Result<()> {
            let (store, lock) = uncertain(&path)?;
            let user = PrincipalId::new(1).expect("principal");
            let scope = store.authorize(user)?;
            let task = original_task(&store)?;
            assert!(!proof(&store, &lock)?);
            let old = store.exit_review(scope, task)?.expect("pending review");
            assert!(old.verified_at.is_none());
            let scope = store.authorize(user)?;
            assert!(matches!(
                store.verify_exit(old.scope, old),
                Err(StoreError::Unauthorized)
            ));
            let current = store.exit_review(scope, task)?.expect("reissued");
            assert!(!store.verify_exit(scope, old)?);
            let mut foreign = current;
            foreign.nonce[0] ^= 1;
            assert!(!store.verify_exit(scope, foreign)?);
            foreign = current;
            foreign.holder_pid ^= 1;
            assert!(!store.verify_exit(scope, foreign)?);
            let outsider = store.authorize(PrincipalId::new(2).expect("outsider"))?;
            assert!(matches!(
                store.exit_review(outsider, task),
                Err(StoreError::Unauthorized)
            ));
            assert!(matches!(
                store.verify_exit(outsider, current),
                Err(StoreError::Unauthorized)
            ));
            assert_eq!(count(&store)?, 0);
            if !alive {
                store.writer.transact(|db| {
                    db.execute_batch(
                        "CREATE TEMP TRIGGER substitute_review AFTER INSERT ON exit_reviews
                    BEGIN UPDATE tasks SET revision=revision+1; END;",
                    )?;
                    Ok(())
                })?;
                assert!(
                    store.verify_exit(scope, current).is_err(),
                    "stale task cannot confirm"
                );
                assert_eq!(count(&store)?, 0);
                assert!(!proof(&store, &lock)?);
                store.writer.transact(|db| {
                    db.execute_batch("DROP TRIGGER substitute_review")?;
                    Ok(())
                })?;
            }
            assert_eq!(store.verify_exit(scope, current)?, !alive);
            assert_eq!(proof(&store, &lock)?, !alive);
            assert!(!store.verify_exit(scope, current)?);
            assert_eq!(count(&store)?, u64::from(!alive));
            let observed = store.exit_review(scope, task)?.expect("diagnostic");
            assert_eq!(observed.verified_at, (!alive).then_some(1_800_000_000));
            store.close()?;
            lock.cancel_startup()?;
            Ok(())
        };
        if alive {
            killed(&path, "ITO_TEST_LOSE_DESCRIPTOR", check)?;
        } else {
            killed(&path, "", || Ok(()))?;
            check()?;
            let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
            assert!(!proof(&store, &lock)?);
            assert_eq!(count(&store)?, 1);
            store.close()?;
            lock.cancel_startup()?;
        }
    }
    Ok(())
}
