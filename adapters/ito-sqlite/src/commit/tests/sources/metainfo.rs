//! The first accepted envelope belongs to the task. Competing creates,
//! failures and later releases must preserve the original replay identity.

mod names;

use super::*;
use ito_ports::{
    acceptance::Remove,
    sources::{ContentId, MetainfoBytes, MetainfoStatus, MetainfoStore},
};

const ORIGINAL: ContentId = ContentId::Hybrid {
    v1: [1; 20],
    v2: [2; 32],
};

fn envelope(content_id: ContentId) -> MetainfoBytes {
    MetainfoBytes::new(b"original", content_id).expect("bounded envelope")
}

fn damage(db: &Connection, trigger: &str, sql: &str) -> Result<()> {
    let definition: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name=?1",
        [trigger],
        |row| row.get(0),
    )?;
    // Reopen against the exact schema so that only the row can fail validation.
    db.execute_batch(&format!("DROP TRIGGER {trigger}; {sql}; {definition}"))?;
    Ok(())
}

#[test]
fn competing_preparations_cannot_replace_the_winning_envelope_at_commit() -> Result<()> {
    for sourced in [false, true] {
        let (directory, mode, request, plan) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let binding = owner(request.clone(), &plan);
        let prepare = |content_id| {
            if sourced {
                store.prepare_sourced_files(request.clone(), root(), vec![target()], content_id)
            } else {
                store.prepare_files(request.clone(), root(), vec![target()], content_id)
            }
        };
        let submit = |input| {
            if sourced {
                store.commit_sourced_files(
                    request.clone(),
                    plan.clone(),
                    manifest(),
                    sources(binding, 1, 2),
                    input,
                )
            } else {
                store.commit_files(request.clone(), plan.clone(), manifest(), input)
            }
        };
        let other = ContentId::Hybrid {
            v1: [1; 20],
            v2: [3; 32],
        };
        for proposed in [Some(ORIGINAL), Some(other), None] {
            assert!(
                matches!(prepare(proposed), Ok(Admission::Create { task, .. }) if task == binding.task)
            );
        }
        let receipt = submit(Some(envelope(ORIGINAL))).expect("first commit");
        for different in [None, Some(other)] {
            assert_eq!(
                submit(different.map(envelope)),
                Err(StoreFailure::RequestConflict)
            );
            assert_eq!(prepare(different), Err(StoreFailure::RequestConflict));
        }
        let same = MetainfoBytes::new(b"other layers", ORIGINAL).expect("same identity");
        assert_eq!(submit(Some(same)), Ok(receipt));
        assert_eq!(
            store.load_metainfo(request.scope, binding.task),
            Ok(Some(envelope(ORIGINAL)))
        );
        assert_eq!(
            store.task(request.scope, binding.task),
            Ok(Some(plan.next().clone()))
        );
        assert_acceptance(&open::reader(&path)?, 1);
        store.revoke(request.scope.principal)?;
        assert_eq!(
            submit(Some(envelope(other))),
            Err(StoreFailure::Unauthorized)
        );
        store.close()?;
    }
    Ok(())
}

#[test]
fn equal_length_damage_is_detected_only_when_the_owner_loads_the_bytes() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let receipt = store
        .commit_files(request.clone(), plan, manifest(), Some(envelope(ORIGINAL)))
        .expect("accepted");
    store.close()?;
    damage(
        &Connection::open(&path)?,
        "protect_metainfo_update",
        "UPDATE task_metainfo SET envelope=zeroblob(length(envelope))",
    )?;
    let reopened = SqliteStore::open(&path, mode, FixedClock)?;
    let other = reopened.authorize(PrincipalId::new(4).expect("other caller"))?;
    assert_eq!(reopened.load_metainfo(other, receipt.task), Ok(None));
    assert_eq!(
        reopened.metainfo_status(request.scope.history(), receipt.task),
        Ok(MetainfoStatus::Admitted(ORIGINAL))
    );
    assert_eq!(
        reopened.load_metainfo(request.scope, receipt.task),
        Err(StoreFailure::Corrupt)
    );
    assert_acceptance(&open::reader(&path)?, 1);
    reopened.close()
}

#[test]
fn missing_records_and_incomplete_live_envelopes_never_count_as_omitted_input() -> Result<()> {
    for (trigger, sql) in [
        ("protect_metainfo_delete", "DELETE FROM task_metainfo"),
        (
            "protect_metainfo_update",
            "UPDATE task_metainfo SET envelope=NULL",
        ),
        (
            "protect_metainfo_update",
            "PRAGMA ignore_check_constraints=ON; UPDATE task_metainfo SET digest=NULL",
        ),
        (
            "protect_metainfo_update",
            "PRAGMA ignore_check_constraints=ON; UPDATE task_metainfo SET v2=zeroblob(31)",
        ),
        (
            "protect_metainfo_update",
            "PRAGMA ignore_check_constraints=ON; UPDATE task_metainfo SET origin='absent'",
        ),
    ] {
        let (directory, mode, request, plan) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let receipt = store
            .commit_files(request.clone(), plan, manifest(), Some(envelope(ORIGINAL)))
            .expect("accepted");
        damage(&Connection::open(&path)?, trigger, sql)?;
        assert_eq!(
            store.load_metainfo(request.scope, receipt.task),
            Err(StoreFailure::Corrupt),
            "{sql}"
        );
        assert_eq!(
            store.prepare_files(request, root(), vec![target()], None),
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

#[test]
fn neither_replacement_nor_early_retirement_can_rewrite_admission() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let receipt = store
        .commit_files(request.clone(), plan, manifest(), Some(envelope(ORIGINAL)))
        .expect("accepted");
    let db = Connection::open(&path)?;
    db.execute_batch("PRAGMA recursive_triggers=OFF")?;
    for sql in [
        "DELETE FROM task_metainfo",
        "UPDATE task_metainfo SET envelope=NULL",
        "UPDATE task_metainfo SET envelope=x'01'",
        "UPDATE task_metainfo SET v1=NULL",
        "UPDATE task_metainfo SET digest=zeroblob(32)",
        "UPDATE task_metainfo SET origin='supplied'",
        "INSERT OR REPLACE INTO task_metainfo(task_id, origin) SELECT task_id,'absent' FROM tasks",
    ] {
        let error = db.execute(sql, []).expect_err("immutable admission");
        assert_eq!(
            error.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "{sql}"
        );
    }
    assert_eq!(
        store.load_metainfo(request.scope, receipt.task),
        Ok(Some(envelope(ORIGINAL)))
    );
    assert_acceptance(&db, 1);
    store.close()
}

#[test]
fn a_missing_live_envelope_cannot_be_hidden_by_releasing_its_claim() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let receipt = store
        .commit_files(
            request.clone(),
            plan.clone(),
            manifest(),
            Some(envelope(ORIGINAL)),
        )
        .expect("accepted");
    let command = Remove {
        request: RequestId::new(5).expect("remove"),
        task: receipt.task,
        expected: receipt.control_version,
    };
    let remove = CommitPlan::remove(plan.next(), command).expect("remove before dispatch");
    let release = CommitPlan::release(remove.next()).expect("no writer");
    store
        .commit(
            Request {
                command: Command::Remove(command),
                ..request
            },
            remove.clone(),
        )
        .expect("removed");
    let db = Connection::open(&path)?;
    damage(
        &db,
        "protect_metainfo_update",
        "UPDATE task_metainfo SET envelope=NULL",
    )?;
    let result = store
        .writer
        .transact(move |db| crate::commit::release_with_files(db, &release, Some(&manifest())));
    assert!(matches!(result, Err(StoreError::Corrupt)));
    assert_eq!(
        store.task(request.scope, receipt.task),
        Ok(Some(remove.next().clone()))
    );
    assert!(
        db.prepare(
            "SELECT 1 FROM claims JOIN file_claims USING(execution_id)
        WHERE task_id=?1 AND (SELECT high_water FROM event_cursor)=2"
        )?
        .exists([receipt.task.get()])?
    );
    store.close()
}
