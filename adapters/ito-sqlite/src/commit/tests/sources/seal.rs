//! SQL must make the order final at acceptance and detect broken ownership
//! or gaps on reopen, even with the original schema restored.

use super::*;

fn rejected(db: &Connection, sql: &str) {
    let error = db
        .execute(sql, [])
        .expect_err("invalid source edit accepted");
    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation),
        "{sql}"
    );
}

#[test]
fn an_incomplete_or_silently_skipped_seal_rolls_back_the_entire_create() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let db = Connection::open(&path)?;
    let binding = owner(request.clone(), &plan);
    let submit = || {
        store.commit_sourced_files(
            request.clone(),
            plan.clone(),
            manifest(),
            sources(binding, 1, 2),
            None,
        )
    };
    for target in ["network_sources WHEN NEW.ordinal=2", "network_source_sets"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER skip_one BEFORE INSERT ON {target} BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        assert_eq!(submit(), Err(StoreFailure::Corrupt));
        db.execute_batch("DROP TRIGGER skip_one;")?;
        assert_acceptance(&db, 0);
        for table in ["network_sources", "network_source_sets", "file_manifests"] {
            assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
        }
    }
    submit().expect("reservation remains usable");
    assert_acceptance(&db, 1);
    Ok(())
}

#[test]
fn constrained_entries_cannot_form_a_sparse_or_unbound_set() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let mut db = open::writer(&directory.path().join("profile.db"), mode)?;
    let tx = db.transaction()?;
    let binding = owner(request.clone(), &plan);
    let id = binding.task.get();
    accept(&tx, &FixedClock, request, &plan)?;
    for values in [
        "0,'tracker',0,x'01'",
        "129,'tracker',0,x'01'",
        "1,'tracker',128,x'01'",
        "1,'tracker',-1,x'01'",
        "1,'other',0,x'01'",
        "1,'web_seed',1,x'01'",
        "1,'http_seed',1,x'01'",
        "1,'explicit_peer',1,x'01'",
        "1,'tracker',0,x''",
        "1,'tracker',0,zeroblob(4353)",
        "1,'tracker',0,'text'",
    ] {
        rejected(
            &tx,
            &format!("INSERT INTO network_sources VALUES({id},{values})"),
        );
    }
    tx.execute(
        "INSERT INTO network_sources VALUES(?1,2,'web_seed',0,x'01')",
        [id],
    )?;
    let seal = |profile, source, count, len| {
        format!(
            "INSERT INTO network_source_sets VALUES({id},{profile},{source},{id},{count},zeroblob({len}))"
        )
    };
    let profile = binding.profile.get();
    let source = binding.source.get();
    rejected(&tx, &seal(profile, source, 1, 32));
    rejected(&tx, &seal(profile, source, 2, 32));
    tx.execute(
        "INSERT INTO network_sources VALUES(?1,1,'tracker',0,x'01')",
        [id],
    )?;
    rejected(&tx, &seal(99, source, 2, 32));
    rejected(&tx, &seal(profile, 99, 2, 32));
    rejected(&tx, &seal(profile, source, 2, 31));
    rejected(&tx, &seal(profile, source, 2, 33));
    tx.execute(&seal(profile, source, 2, 32), [])?;
    // No initial file manifest exists. Deferred ownership fails at commit.
    let error = tx.commit().expect_err("unmanaged task");
    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
    assert_acceptance(&db, 0);
    Ok(())
}

#[test]
fn neither_update_delete_append_nor_replace_can_change_accepted_sources() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let binding = owner(request.clone(), &plan);
    store
        .commit_sourced_files(request, plan, manifest(), sources(binding, 1, 2), None)
        .expect("accepted");
    store.close()?;
    let db = Connection::open(path)?;
    db.execute_batch("PRAGMA recursive_triggers=OFF;")?;
    for sql in [
        "DELETE FROM network_source_sets",
        "DELETE FROM network_sources",
        "UPDATE network_sources SET tier=0",
        "UPDATE network_source_sets SET tag=zeroblob(32)",
        "INSERT INTO network_sources SELECT task_id,5,'tracker',0,x'01' FROM network_source_sets",
        "INSERT OR REPLACE INTO network_sources SELECT * FROM network_sources",
        "INSERT OR REPLACE INTO network_source_sets SELECT * FROM network_source_sets",
    ] {
        rejected(&db, sql);
    }
    Ok(())
}

#[test]
fn cold_reads_reject_damaged_positions_and_owners_without_asking_for_a_key() -> Result<()> {
    for (trigger, sql) in [
        (
            "protect_network_source_delete",
            "DELETE FROM network_sources WHERE ordinal=2",
        ),
        (
            "protect_network_source_update",
            "UPDATE network_sources SET ordinal=6 WHERE ordinal=2",
        ),
        (
            "protect_network_source_update",
            "UPDATE network_sources SET ciphertext=NULL WHERE ordinal=1",
        ),
        (
            "protect_network_source_set_update",
            "UPDATE network_source_sets SET profile_id=99",
        ),
        (
            "protect_network_source_set_update",
            "UPDATE network_source_sets SET source_id=99",
        ),
        (
            "protect_network_source_set_delete",
            "PRAGMA foreign_keys=OFF; DELETE FROM network_source_sets",
        ),
    ] {
        let (directory, mode, request, plan) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let binding = owner(request.clone(), &plan);
        store
            .commit_sourced_files(
                request.clone(),
                plan,
                manifest(),
                sources(binding, 1, 2),
                None,
            )
            .expect("accepted");
        let db = Connection::open(&path)?;
        let definition: String = db.query_row(
            "SELECT sql FROM sqlite_schema WHERE name=?1",
            [trigger],
            |r| r.get(0),
        )?;
        db.execute_batch(&format!("DROP TRIGGER {trigger}; {sql}; {definition}"))?;
        drop(db);
        assert_eq!(
            store.prepare_sourced_files(request.clone(), root(), vec![target()], None),
            Err(StoreFailure::Corrupt),
            "{sql}"
        );
        assert_eq!(
            store.load_sources(request.scope, binding.task),
            Err(StoreFailure::Corrupt),
            "{sql}"
        );
        store.close()?;
        assert!(
            matches!(
                SqliteStore::open(&path, mode, FixedClock),
                Err(StoreError::Corrupt)
            ),
            "{sql}"
        );
    }
    Ok(())
}
