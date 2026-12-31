//! Killing the writer while publishing must expose exactly one committed state.

use super::*;
use crate::{OpenMode, open, writer};
use rusqlite::TransactionBehavior;

fn cut(commit: bool, test: &str) -> Result<()> {
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let store = SqliteStore::create(path, Time)?;
        let first = store.reserve_key().expect("first");
        assert_eq!(store.publish_key(first), Ok(()));
        let next = store.reserve_key().expect("next");
        let expected = if commit { next } else { first };
        std::fs::write(
            path.with_extension("version"),
            expected.key_version().get().to_be_bytes(),
        )?;
        let history = store.history();
        store.close()?;
        let mode = OpenMode::Existing {
            profile: history.profile,
            epoch: history.epoch,
        };
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::super::publish(&tx, next)?;
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        if commit {
            tx.commit()?;
        }
        return open::wait_for_kill();
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let module = module_path!().split_once("::").expect("module").1;
    open::interrupt_test(&path, &format!("{module}::{test}"))?;
    let expected = std::fs::read(path.with_extension("version"))?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, None, Time)?;
        let version = store.active_key().expect("active").expect("published");
        assert_eq!(version.get().to_be_bytes().as_slice(), expected);
        assert_eq!(
            store.read(|db| Ok(db.query_row(
                "SELECT pending_version IS NULL FROM source_keys",
                [],
                |row| row.get::<_, bool>(0)
            )?))?,
            commit
        );
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_kill_before_publication_preserves_the_pending_slot() -> Result<()> {
    cut(
        false,
        "a_kill_before_publication_preserves_the_pending_slot",
    )
}

#[test]
fn a_kill_after_publication_preserves_the_commit() -> Result<()> {
    cut(true, "a_kill_after_publication_preserves_the_commit")
}

#[test]
fn a_lost_publication_reply_can_be_resolved_by_the_active_version() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    let pending = store.reserve_key().expect("pending");
    let history = store.history();
    store.close()?;
    let mode = OpenMode::Existing {
        profile: history.profile,
        epoch: history.epoch,
    };
    let mut db = writer::WriteConnection::new(open::writer(&path, mode)?)?;
    let lost = db
        .transaction(
            |db| super::super::publish(db, pending),
            |tx| {
                tx.commit()?;
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                    None,
                ))
            },
        )
        .expect_err("lost reply");
    assert_eq!(StoreFailure::from(lost), StoreFailure::OutcomeUnknown);
    drop(db);
    let store = SqliteStore::open(&path, None, Time)?;
    assert_eq!(store.active_key(), Ok(Some(pending.key_version())));
    assert_eq!(store.publish_key(pending), Ok(()));
    store.close()
}
