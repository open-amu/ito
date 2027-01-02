//! A clear, its receipt, its event and removal of replaced ciphertext
//! survive a killed writer together or leave the previous version intact.

use super::*;
use crate::{OpenMode, open};

fn cut(committed: bool, test: &str) -> Result<()> {
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let store = SqliteStore::open(path, None, Time)?;
        let scope = store.authorize(PrincipalId::new(1).expect("owner"))?;
        let number = store
            .read(|db| Ok(db.query_row("SELECT task_id FROM tasks", [], |row| row.get(0))?))?;
        let task = ito_domain::TaskId::new(number).expect("task");
        store.close()?;
        let mode = OpenMode::Existing {
            profile: scope.profile,
            epoch: scope.epoch,
        };
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let receipt = record(&tx, scope, task, None)?;
        assert_eq!(receipt.sequence.get(), 3);
        assert_eq!(super::super::load(&tx, task)?, None);
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        if committed {
            tx.commit()?;
        }
        return open::wait_for_kill();
    }
    let (dir, store, scope, owner) = create(true)?;
    edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    store.close()?;
    let path = dir.path().join("edits.db");
    let module = module_path!().split_once("::").expect("module").1;
    open::interrupt_test(&path, &format!("{module}::{test}"))?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, None, Time)?;
        let scope = store.authorize(PrincipalId::new(1).expect("owner"))?;
        assert_eq!(
            store.load_sources(scope, owner.task),
            Ok((!committed).then(|| sealed(owner, 2)))
        );
        store.read(|db| {
            for query in [
                "SELECT 1 FROM receipts WHERE seq=3",
                "SELECT 1 FROM events WHERE seq=3",
                "SELECT 1 FROM task_edits WHERE control_version=3 AND operand=zeroblob(34)",
            ] {
                assert_eq!(db.prepare(query)?.exists([])?, committed, "{query}");
            }
            assert_eq!(
                db.prepare("SELECT 1 FROM tracker_sources")?.exists([])?,
                !committed
            );
            Ok(())
        })?;
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_kill_before_clear_keeps_the_previous_batch() -> Result<()> {
    cut(false, "a_kill_before_clear_keeps_the_previous_batch")
}

#[test]
fn a_kill_after_clear_keeps_the_empty_receipt() -> Result<()> {
    cut(true, "a_kill_after_clear_keeps_the_empty_receipt")
}
