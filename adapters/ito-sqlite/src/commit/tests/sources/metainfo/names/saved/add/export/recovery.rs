//! Historical proof must survive loss of the caller, but must not enable
//! another publication after a restore, partial record or quota refusal.

use super::*;
use ito_ports::export::MAX_EXPORTS_PER_TASK;
use ito_ports::recovery::{ProfileInventory, RecoveryStore};

#[test]
fn the_final_slot_is_replayable_and_the_next_one_cannot_enter() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = parked(&store, request.clone(), create)?;
    let (grant, record) = copy(&store, request.clone(), &task);
    let scope = request.scope;
    let id = record.source.task;
    let mut batch = record.clone();
    // Batch only the flush. Use the same transaction checks and real
    // triggers through the first 4095 destinations.
    assert_eq!(MAX_EXPORTS_PER_TASK, 4096);
    store.writer.transact(move |db| {
        for n in 1..MAX_EXPORTS_PER_TASK {
            batch.destination[..8].copy_from_slice(&(n as u64).to_be_bytes());
            batch.proof.token = FileIdentity::new(n as u128 + 100).expect("unique");
            let plan = ExportPlan::prepare_export(batch.clone(), grant).expect("prepare");
            crate::export::commit(db, scope, &plan)?;
        }
        Ok(())
    })?;
    let lookup = |d| store.export_record(scope, id, d);
    assert_eq!(lookup(record.destination), Ok(None));
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("last");
    store.commit_export(scope, prepare).expect("final slot");
    let mut extra = record.clone();
    extra.proof.token = FileIdentity::new(9000).expect("extra");
    extra.destination = [12; 32];
    assert_eq!(lookup(extra.destination), Err(StoreFailure::QuotaExceeded));
    let excess = ExportPlan::prepare_export(extra, grant).expect("extra");
    assert_eq!(
        store.commit_export(scope, excess),
        Err(StoreFailure::QuotaExceeded)
    );
    assert_eq!(lookup(record.destination), Ok(Some(record.clone())));
    let publish = ExportPlan::publish_export(&record, grant).expect("publish");
    store
        .commit_export(scope, publish.clone())
        .expect("transition at limit");
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.export_record(scope, id, record.destination),
        Ok(Some(publish.next().clone()))
    );
    store.close()
}

#[test]
fn a_missing_or_forged_export_does_not_authorize_another_rename() -> Result<()> {
    for (trigger, statement) in [
        ("protect_export", "UPDATE exports SET phase='published'"),
        ("protect_export", "UPDATE exports SET digest=zeroblob(32)"),
        ("retain_export", "DELETE FROM exports"),
    ] {
        let (dir, mode, request, create) = example();
        let path = dir.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let task = parked(&store, request.clone(), create)?;
        let (grant, record) = copy(&store, request.clone(), &task);
        let scope = request.scope;
        let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
        store.commit_export(scope, prepare).expect("prepared");
        let db = Connection::open(&path)?;
        assert!(
            db.execute("INSERT OR REPLACE INTO exports SELECT * FROM exports", [])
                .is_err()
        );
        assert!(db.execute(statement, []).is_err());
        damage(&db, trigger, statement)?;
        assert_eq!(
            store.export_record(scope, record.source.task, record.destination),
            Err(StoreFailure::Corrupt)
        );
        store.close()?;
        db.execute_batch("DELETE FROM events")?;
        drop(db);
        assert!(matches!(
            SqliteStore::open(&path, mode, FixedClock),
            Err(StoreError::Corrupt)
        ));
    }
    Ok(())
}

#[test]
fn restoring_an_issued_publication_does_not_grant_its_confirmation() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let backup = dir.path().join("backup.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = parked(&store, request.clone(), create)?;
    let (grant, record) = copy(&store, request.clone(), &task);
    let scope = request.scope;
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
    store.commit_export(scope, prepare).expect("prepared");
    let publish = ExportPlan::publish_export(&record, grant).expect("publish");
    store
        .commit_export(scope, publish.clone())
        .expect("publishing");
    let confirm = ExportPlan::confirm_export(publish.next()).expect("observed");
    store.backup(&backup)?;
    store.close()?;
    let restored = SqliteStore::restore(&path, &backup, None, FixedClock)?;
    assert_eq!(
        restored.commit_export(scope, confirm.clone()),
        Err(StoreFailure::WrongEpoch)
    );
    let fresh = restored.authorize(scope.principal)?;
    assert_eq!(
        restored.export_record(fresh, record.source.task, record.destination),
        Err(StoreFailure::RecoveryRequired)
    );
    assert_eq!(
        restored.commit_export(fresh, confirm.clone()),
        Err(StoreFailure::RecoveryRequired)
    );
    let history = restored.history();
    let mark = restored
        .recovery_watermark(history)
        .expect("watermark")
        .expect("held");
    let survey = ProfileInventory {
        history,
        sessions: vec![task.execution().session],
        writers: vec![],
    };
    assert_eq!(restored.verify_inventory(history, mark, survey), Ok(true));
    assert_eq!(
        restored.export_record(fresh, record.source.task, record.destination),
        Ok(Some(publish.next().clone()))
    );
    assert_eq!(
        restored.commit_export(fresh, confirm),
        Err(StoreFailure::StalePlan)
    );
    restored.close()
}

#[test]
fn a_new_direct_grant_can_publish_after_a_writer_handoff_but_the_old_grant_cannot() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = sealed(&store, request.clone(), create)?;
    let binding = task.writers().bindings().next().expect("writer");
    let change = |paused| {
        let task = current(&store, &task)?;
        store
            .writer
            .transact(move |db| control_reply(db, &task, binding, paused))
    };
    change(false)?;
    let (grant, record) = copy(&store, request.clone(), &current(&store, &task)?);
    let scope = request.scope;
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
    store
        .commit_export(scope, prepare)
        .expect("prepared from writer");
    change(true)?;
    let ready = park(&store, &current(&store, &task)?)?;
    let (fresh, same) = copy(&store, request, &ready);
    assert_eq!(record, same);
    assert_ne!(grant.execution(), fresh.execution());
    let late = ExportPlan::publish_export(&record, grant).expect("old grant");
    assert_eq!(
        store.commit_export(scope, late),
        Err(StoreFailure::StalePlan)
    );
    let new = ExportPlan::publish_export(&record, fresh).expect("new grant");
    let gate = std::sync::Barrier::new(2);
    let apply = || {
        gate.wait();
        store.commit_export(scope, new.clone())
    };
    let replies = std::thread::scope(|threads| {
        let first = threads.spawn(apply);
        let second = apply();
        [first.join().expect("first reply"), second]
    });
    assert!(replies.contains(&Ok(())) && replies.contains(&Err(StoreFailure::StalePlan)));
    assert_eq!(
        store.export_record(scope, record.source.task, record.destination),
        Ok(Some(new.next().clone()))
    );
    store.close()
}

#[test]
fn a_lost_commit_reply_leaves_only_the_observed_phase_available() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = parked(&store, request.clone(), create)?;
    let (grant, record) = copy(&store, request.clone(), &task);
    let scope = request.scope;
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
    let publish = ExportPlan::publish_export(&record, grant).expect("publish");
    let confirm = ExportPlan::confirm_export(publish.next()).expect("confirm");
    store.close()?;
    for plan in [prepare, publish, confirm] {
        for saved in [false, true] {
            let mut writer = crate::writer::WriteConnection::new(Connection::open(&path)?)?;
            let outcome = writer.transaction(
                |db| crate::export::commit(db, scope, &plan),
                |tx| {
                    if saved {
                        tx.commit()?;
                    } else {
                        tx.rollback()?;
                    }
                    Err(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                        None,
                    ))
                },
            );
            assert_eq!(
                outcome.map_err(StoreFailure::from),
                Err(StoreFailure::OutcomeUnknown)
            );
            drop(writer);
            let store = SqliteStore::open(&path, mode, FixedClock)?;
            let expected = if saved {
                Some(plan.next())
            } else {
                plan.expected()
            };
            assert_eq!(
                store.export_record(scope, record.source.task, record.destination),
                Ok(expected.cloned())
            );
            store.close()?;
        }
    }
    Ok(())
}
