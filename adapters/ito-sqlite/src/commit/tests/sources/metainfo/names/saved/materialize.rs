//! The first durable observation is a one-way binding. Missing files
//! after confirmation must never regain permission to be created as new.

use super::*;
use core::num::NonZeroU128;
use ito_ports::files::MaterializationStore;

fn pending() -> Payload {
    let mut item = payload(3, "Album/c");
    item.saved.as_mut().expect("reservation").inode = None;
    item
}

#[test]
fn only_the_exact_active_reservation_can_gain_its_first_object_number() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let choice = Choice::first(&store, request, create);
    let file = pending();
    let number = NonZeroU128::new(42);
    assert_eq!(
        store.materialize(&manifest(), &file, None),
        Err(StoreFailure::StalePlan)
    );
    choice.submit(&store, vec![file.clone()])?;
    let next = Choice::choose(
        choice.request.clone(),
        choice.plan.next(),
        7,
        &[super::file(1)],
    );
    let SelectionAdmission::Fresh {
        names: Some(names), ..
    } = store
        .prepare_selection(next.request.clone(), &next.input)
        .expect("next reservation")
    else {
        panic!("missing names")
    };
    assert_eq!(names.reserved, ["Album/c"]);
    let mut collision = payload(1, "Album/c");
    collision.saved.as_mut().expect("pending").inode = None;
    assert!(next.submit(&store, vec![collision]).is_err());
    assert_eq!(
        store.receipt(next.request.scope, next.request.command.id()),
        Ok(None)
    );
    let db = Connection::open(&path)?;
    for assignment in [
        "path='Album/d'",
        "parent_token=randomblob(16)",
        "object_token=randomblob(16)",
        "file_id=1",
        "file_token=randomblob(16)",
    ] {
        let sql = format!(
            "UPDATE saved_files SET inode=randomblob(16),digest=randomblob(32),{assignment}"
        );
        assert!(db.execute(&sql, []).is_err(), "{sql}");
    }
    let mut other = manifest();
    other.root = FileIdentity::new(88).expect("other root");
    assert!(store.materialize(&other, &file, number).is_err());
    other = manifest();
    other.container = FileIdentity::new(88).expect("other container");
    assert!(store.materialize(&other, &file, number).is_err());
    for i in 0..6 {
        let mut wrong = file.clone();
        let saved = wrong.saved.as_mut().expect("file");
        let token = FileIdentity::new(88).expect("other");
        match i {
            0 => saved.parent = token,
            1 => saved.identity = token,
            2 => saved.path = "Album/d".to_string(),
            3 => wrong.artifact.identity = token,
            4 => wrong.file_id = super::file(1),
            _ => saved.inode = number,
        }
        assert!(
            store.materialize(&manifest(), &wrong, number).is_err(),
            "{i}"
        );
    }
    db.execute_batch(
        "CREATE TRIGGER suppress BEFORE UPDATE ON saved_files BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(
        store.materialize(&manifest(), &file, number),
        Err(StoreFailure::Corrupt)
    );
    assert_eq!(store.materialize(&manifest(), &file, None), Ok(None));
    db.execute_batch("DROP TRIGGER suppress")?;
    for observed in [number, number, None] {
        assert_eq!(store.materialize(&manifest(), &file, observed), Ok(number));
    }
    let mut bound = file.clone();
    bound.saved.as_mut().expect("file").inode = number;
    assert_eq!(store.materialize(&manifest(), &bound, None), Ok(number));
    assert_eq!(
        store.materialize(&manifest(), &file, NonZeroU128::new(43)),
        Err(StoreFailure::StalePlan)
    );
    assert!(
        db.execute(
            "UPDATE saved_files SET inode=NULL,digest=randomblob(32)",
            []
        )
        .is_err()
    );
    assert!(
        choice
            .listing(&store)
            .expect("listing")
            .locations
            .expect("reserved")
            .1
            == [bound]
    );
    store.close()?;
    for observed in [None, number] {
        assert_eq!(
            store.materialize(&manifest(), &file, observed),
            Err(StoreFailure::Closed)
        );
    }
    Ok(())
}

fn cut(committed: bool, test: &str) -> Result<()> {
    let number = NonZeroU128::new(42).expect("number");
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let (mode, request, create) = reserve_at(path);
        let store = SqliteStore::open(path, mode, FixedClock)?;
        Choice::first(&store, request, create).submit(&store, vec![pending()])?;
        store.close()?;
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let base = manifest();
        crate::selection::saved::confirm(&tx, (base.root, base.container), &pending(), number)?;
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        if committed {
            tx.commit()?;
        }
        return open::wait_for_kill();
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let module = module_path!().split_once("::").expect("test").1;
    open::interrupt_test(&path, &format!("{module}::{test}"))?;
    for retry in [false, true] {
        let store = SqliteStore::open(&path, None, FixedClock)?;
        assert_eq!(
            store.materialize(&manifest(), &pending(), None),
            Ok((committed || retry).then_some(number))
        );
        assert_eq!(
            store.materialize(&manifest(), &pending(), Some(number)),
            Ok(Some(number))
        );
        store.close()?;
    }
    Ok(())
}

#[test]
fn kill_before_identity_commit_preserves_the_reservation() -> Result<()> {
    cut(
        false,
        "kill_before_identity_commit_preserves_the_reservation",
    )
}

#[test]
fn kill_after_identity_commit_preserves_the_object_without_a_reply() -> Result<()> {
    cut(
        true,
        "kill_after_identity_commit_preserves_the_object_without_a_reply",
    )
}
