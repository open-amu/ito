//! The only durable proof of a change is the complete command, including
//! its receipt and event. Committing the intent does not issue a send.

use super::*;

fn cut(committed: bool, test: &str) -> Result<()> {
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let (mode, request, create) = reserve_at(path);
        let store = SqliteStore::open(path, mode, FixedClock)?;
        let (_, task) = add_with(&store, request.clone(), create, uploading())?;
        store.close()?;
        let (off, disable) = edit(request, &task, 8, SharingIntent::default());
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let accepted = accept(&tx, &FixedClock, off, &disable)?;
        assert_eq!(accepted.sequence.get(), 2);
        assert_eq!(
            intent(&tx, accepted.task, accepted.control_version)?,
            Some(SharingIntent::default())
        );
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        if committed {
            tx.commit()?;
        }
        return open::wait_for_kill();
    }
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let module = module_path!().split_once("::").expect("test module").1;
    open::interrupt_test(&path, &format!("{module}::{test}"))?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, None, FixedClock)?;
        let scope = store.authorize(PrincipalId::new(3).expect("owner"))?;
        let (created, _) = store
            .added(scope, root(), &[target()], &uploading(), false)
            .expect("replay")
            .expect("original");
        let task = store
            .task(scope, created.task)
            .expect("authorized")
            .expect("task");
        let expected = 1 + u64::from(committed);
        assert_eq!(task.control_version().get(), expected);
        assert_eq!(task.revision().get(), expected);
        assert_eq!(task.desired(), Desired::Paused);
        let receipt = store
            .receipt(scope, RequestId::new(8).expect("edit"))
            .expect("lookup");
        assert_eq!(
            receipt.map(|record| record.sequence.get()),
            committed.then_some(2)
        );
        let db = open::reader(&path)?;
        let after = if committed {
            SharingIntent::default()
        } else {
            enabled()
        };
        assert_eq!(
            intent(&db, created.task, task.control_version())?,
            Some(after)
        );
        assert_eq!(
            intent(&db, created.task, created.control_version)?,
            Some(enabled())
        );
        for table in ["receipts", "operations", "sharing_intents", "events"] {
            assert_eq!(
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, u64>(0))?,
                expected,
                "{table}"
            );
        }
        for table in ["sharing_settings", "checkpoints", "attempts"] {
            assert!(
                !db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?,
                "{table}"
            );
        }
        assert!(
            db.prepare("SELECT 1 FROM claims WHERE task_id=?1")?
                .exists([created.task.get()])?
        );
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_kill_before_a_stop_commit_keeps_the_previous_policy() -> Result<()> {
    cut(
        false,
        "a_kill_before_a_stop_commit_keeps_the_previous_policy",
    )
}

#[test]
fn a_kill_after_a_stop_commit_keeps_the_explicit_stop_and_receipt() -> Result<()> {
    cut(
        true,
        "a_kill_after_a_stop_commit_keeps_the_explicit_stop_and_receipt",
    )
}

#[test]
fn an_interrupted_edit_can_only_replay_the_committed_policy() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (_, task) = add(&store, request.clone(), create, Start::Paused)?;
    store.close()?;
    let (on, enable) = edit(request, &task, 8, enabled());
    let db = open::writer(&path, mode)?;
    let mut writer = writer::WriteConnection::new(db)?;
    let reader = open::reader(&path)?;
    for table in ["sharing_intents", "events"] {
        writer.transaction(|db| {
            db.execute_batch(&format!("CREATE TEMP TRIGGER omit BEFORE INSERT ON {table} BEGIN SELECT RAISE(IGNORE); END;"))?;
            Ok(())
        },Transaction::commit)?;
        assert!(matches!(
            writer.transaction(
                |db| accept(db, &FixedClock, on.clone(), &enable),
                Transaction::commit
            ),
            Err(StoreError::Corrupt)
        ));
        assert_acceptance(&reader, 1);
        assert!(
            !reader
                .prepare("SELECT 1 FROM sharing_intents")?
                .exists([])?
        );
        writer.transaction(
            |db| Ok(db.execute_batch("DROP TRIGGER temp.omit")?),
            Transaction::commit,
        )?;
    }
    let lost = writer
        .transaction(
            |db| accept(db, &FixedClock, on.clone(), &enable),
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
    drop(writer);
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let accepted = store.commit(on.clone(), enable.clone()).expect("replay");
    assert_eq!(accepted.sequence.get(), 2);
    assert_eq!(store.prepare(on), Ok(Admission::Replay(accepted)));
    assert_eq!(current(&store, &task)?, *enable.next());
    assert_eq!(
        reader.query_row("SELECT count(*) FROM sharing_intents", [], |r| r
            .get::<_, u64>(0))?,
        1
    );
    store.close()
}
