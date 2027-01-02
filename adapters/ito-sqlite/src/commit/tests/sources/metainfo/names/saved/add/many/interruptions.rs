//! Simulate a real full SQLite page budget and terminate a writer with
//! each prefix still uncommitted in the WAL.

use super::*;

#[test]
fn killing_before_or_after_each_member_page_never_grants_a_partial_selection() -> Result<()> {
    const TEST: &str = "killing_before_or_after_each_member_page_never_grants_a_partial_selection";
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let through = path
            .file_stem()
            .expect("page")
            .to_str()
            .expect("decimal")
            .parse::<u64>()
            .expect("member");
        let (mode, request, plan) = reserve_at(path);
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // FAIL keeps the transaction and the preceding page live. Flush it
        // to the WAL and stop the child without running rollback or Drop.
        tx.execute_batch(&format!(
            "CREATE TEMP TRIGGER cut BEFORE INSERT ON selection_members
             WHEN (SELECT count(*) FROM selection_members)={through}
             BEGIN SELECT RAISE(FAIL,'cut between pages'); END;"
        ))?;
        let result = Album(257).insert(&tx, request, plan);
        assert_eq!(result.is_ok(), through == 257);
        assert_eq!(
            tx.query_row("SELECT count(*) FROM selection_members", [], |r| r
                .get::<_, u64>(0))?,
            through
        );
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        return open::wait_for_kill();
    }
    let module = module_path!().split_once("::").expect("module").1;
    for through in [0, 128, 256, 257] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join(format!("{through}.db"));
        open::interrupt_test(&path, &format!("{module}::{TEST}"))?;
        let store = SqliteStore::open(&path, None, FixedClock)?;
        let db = open::reader(&path)?;
        assert_acceptance(&db, 0);
        for table in [
            "task_titles",
            "task_file_names",
            "payloads",
            "payload_claims",
            "saved_files",
            "selection_members",
            "selection_heads",
        ] {
            assert!(
                !db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?,
                "{table}"
            );
        }
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_full_member_transaction_can_retry_without_stray_paths_or_receipts() -> Result<()> {
    let (dir, mode, request, plan) = example();
    let path = dir.path().join("profile.db");
    let db = open::writer(&path, mode)?;
    let pages: u32 = db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    db.pragma_update(None, "max_page_count", pages + 4)?;
    let mut writer = writer::WriteConnection::new(db)?;
    let failure = writer
        .transaction(
            |db| Album(2000).insert(db, request.clone(), plan.clone()),
            Transaction::commit,
        )
        .expect_err("out of pages");
    assert_eq!(StoreFailure::from(failure), StoreFailure::Full);
    drop(writer);
    let db = open::writer(&path, mode)?;
    assert_acceptance(&db, 0);
    for table in [
        "task_titles",
        "task_file_names",
        "saved_files",
        "payload_claims",
        "selection_members",
    ] {
        assert!(
            !db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?,
            "{table}"
        );
    }
    let mut writer = writer::WriteConnection::new(db)?;
    let accepted = writer.transaction(
        |db| Album(2000).insert(db, request, plan),
        Transaction::commit,
    )?;
    assert_eq!(accepted.sequence.get(), 1);
    drop(writer);
    let db = open::reader(&path)?;
    assert_acceptance(&db, 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM saved_files", [], |r| r
            .get::<_, usize>(0))?,
        2000
    );
    Ok(())
}
