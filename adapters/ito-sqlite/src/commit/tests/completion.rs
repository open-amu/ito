use super::*;

#[test]
fn sqlite_full_at_the_completion_boundary_rolls_back_every_table() {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let mut db = open::writer(&path, mode).expect("writer");
    let reader = open::reader(&path).expect("independent reader");
    db.execute_batch("CREATE TABLE fill_disk(data BLOB);")
        .expect("fault fixture");
    let pages: u32 = db
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .expect("page count");
    db.pragma_update(None, "max_page_count", pages + 4)
        .expect("constrain file growth");

    let failed = writer::transaction(
        &mut db,
        |conn| accept(conn, &FixedClock, request, &plan),
        |tx| {
            assert_acceptance(&tx, 1);
            assert_acceptance(&reader, 0);
            // Force a real SQLITE_FULL on the final page allocation without
            // exhausting the host volume or changing the production writer.
            tx.execute("INSERT INTO fill_disk VALUES(zeroblob(1048576))", [])?;
            tx.commit()
        },
    );
    assert!(
        matches!(failed, Err(StoreError::Commit(error)) if error.sqlite_error_code() == Some(ErrorCode::DiskFull))
    );
    assert_acceptance(&reader, 0);
    drop(db);
    let mut reopened = open::writer(&path, mode).expect("restart");
    assert_acceptance(&reopened, 0);
    let receipt = writer::transaction(
        &mut reopened,
        |db| accept(db, &FixedClock, request, &plan),
        Transaction::commit,
    )
    .expect("retry the same request");
    assert_eq!(receipt.sequence.get(), 1);
    assert_acceptance(&reader, 1);
}

#[test]
fn a_lost_commit_result_is_unknown_and_resolved_by_the_original_receipt() {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let mut db = open::writer(&path, mode).expect("writer");
    let error = writer::transaction(
        &mut db,
        |db| accept(db, &FixedClock, request, &plan),
        |tx| {
            tx.commit()?;
            Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                None,
            ))
        },
    )
    .expect_err("lost completion notification");
    assert_eq!(StoreFailure::from(error), StoreFailure::OutcomeUnknown);
    let replay = writer::transaction(
        &mut db,
        |db| accept(db, &FixedClock, request, &plan),
        Transaction::commit,
    )
    .expect("resolve the unknown outcome");
    assert_eq!(replay.sequence.get(), 1);
    assert_acceptance(&db, 1);
}

#[test]
fn a_native_commit_failure_does_not_publish_the_receipt() {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let mut db = open::writer(&path, mode).expect("writer");
    db.execute_batch(
        "CREATE TABLE deferred_check (
             task_id INTEGER REFERENCES tasks DEFERRABLE INITIALLY DEFERRED
         );
         CREATE TRIGGER fail_commit AFTER INSERT ON events BEGIN
             INSERT INTO deferred_check VALUES (-1);
         END;",
    )
    .expect("defer the constraint until COMMIT");
    let result = writer::transaction(
        &mut db,
        |db| accept(db, &FixedClock, request, &plan),
        Transaction::commit,
    );
    assert!(
        matches!(result, Err(StoreError::Commit(e)) if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation))
    );
    assert!(db.is_autocommit());
    assert_acceptance(&open::reader(&path).expect("independent reader"), 0);
}
