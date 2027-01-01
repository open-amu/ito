//! A growing bitmap can leave the completion unchanged. Check the exact
//! counts at the task, event and inherited checkpoint boundaries.

use super::*;

#[test]
fn each_seal_stores_distinct_piece_bytes_with_the_same_event_revision() -> Result<()> {
    let f = Fixture::running()?;
    f.replace()?;
    // The second file spans one full piece and a one-byte tail.
    for (serial, pieces, expected) in [
        (1, vec![false; 3], 0),
        (2, vec![false, true, false], 4),
        (3, vec![false, true, true], 5),
    ] {
        let revision = f.task()?.revision().get();
        f.seal_verified(serial, pieces)?;
        let after = f.task()?;
        assert_eq!(after.revision().get(), revision + 1);
        assert!(
            f.db.prepare(
                "SELECT 1 FROM tasks t JOIN events e ON e.seq=t.updated_seq AND e.task_id=t.task_id
               WHERE e.kind='checkpoint' AND t.revision=e.revision AND t.revision=?1
                 AND e.verified_bytes=?2 AND e.wanted_bytes=5
                 AND t.verified_bytes=?2 AND t.wanted_bytes=5"
            )?
            .exists([revision + 1, expected])?
        );
    }
    Ok(())
}

#[test]
fn changing_only_a_byte_count_requires_a_new_seal_and_event() -> Result<()> {
    let f = Fixture::new()?;
    f.seal_verified(1, vec![false; 3])?;
    // Even a change satisfying all row constraints is not a new seal.
    for table in ["tasks", "events"] {
        for edit in ["verified_bytes=1", "wanted_bytes=5"] {
            let sql = format!("UPDATE {table} SET {edit}");
            let error = f.db.execute(&sql, []).expect_err("immutable progress");
            assert_eq!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation),
                "{sql}"
            );
        }
    }
    projection::completion::validate(&f.db)
}

#[test]
fn unguarded_task_or_event_byte_changes_conflict_even_with_the_same_completion() -> Result<()> {
    let f = Fixture::new()?;
    f.seal_verified(1, vec![false; 3])?;
    for (table, guard) in [
        ("tasks", "guard_completion"),
        ("events", "protect_completion_event_with_settings"),
    ] {
        for edit in ["verified_bytes=1", "wanted_bytes=5"] {
            let tx = f.db.unchecked_transaction()?;
            tx.execute(&format!("DROP TRIGGER {guard}"), [])?;
            assert_eq!(tx.execute(&format!("UPDATE {table} SET {edit}"), [])?, 1);
            assert!(matches!(
                projection::completion::validate(&tx),
                Err(StoreError::Corrupt)
            ));
            tx.rollback()?;
        }
    }
    projection::completion::validate(&f.db)
}

#[test]
fn a_local_or_inherited_byte_count_must_match_the_source_bitmap_after_pruning() -> Result<()> {
    for inherited in [false, true] {
        let f = Fixture::new()?;
        let saved = f.seal_verified(1, vec![false; 3])?;
        if inherited {
            f.handoff(&saved)?;
            f.confirm()?;
        }
        assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
        f.db.execute("DELETE FROM events", [])?;
        f.db.execute("DROP TRIGGER guard_completion", [])?;
        for edit in ["verified_bytes=1", "wanted_bytes=5"] {
            let tx = f.db.unchecked_transaction()?;
            assert_eq!(tx.execute(&format!("UPDATE tasks SET {edit}"), [])?, 1);
            assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
            tx.rollback()?;
        }
        assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    }
    Ok(())
}

#[test]
fn task_and_event_constraints_bind_both_counts_to_the_completion() -> Result<()> {
    let f = Fixture::new()?;
    f.seal_verified(1, vec![false; 3])?;
    f.db.execute_batch(
        "DROP TRIGGER guard_completion; DROP TRIGGER protect_completion_event_with_settings;",
    )?;
    for table in ["tasks", "events"] {
        for edit in [
            "verified_bytes=NULL",
            "wanted_bytes=NULL",
            "verified_bytes=-1",
            "verified_bytes=5",
            "verified_bytes=4",
            "completion='wanted_only'",
            "completion='all_verified'",
        ] {
            let sql = format!("UPDATE {table} SET {edit}");
            let error = f.db.execute(&sql, []).expect_err("invalid progress");
            assert_eq!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation),
                "{sql}"
            );
        }
        let clear = if table == "tasks" {
            "completion=NULL,completion_version=NULL"
        } else {
            "completion=NULL"
        };
        for retained in [",verified_bytes=NULL", ",wanted_bytes=NULL"] {
            let sql = format!("UPDATE {table} SET {clear}{retained}");
            assert!(f.db.execute(&sql, []).is_err(), "{sql}");
        }
        let empty = format!("UPDATE {table} SET completion='wanted_only',wanted_bytes=0");
        assert_eq!(f.db.execute(&empty, [])?, 1);
    }
    projection::completion::validate(&f.db)
}
