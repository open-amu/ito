//! An incomplete or altered physical mapping cannot be used for a
//! second grant, even if a different current choice hides its file.

use super::*;

#[test]
fn a_different_unselected_payload_cannot_shift_the_first_path_reservation() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let mut first = Choice::first(&store, request, plan);
    let input =
        SelectionInput::before_dispatch(&Layout(2), first.input.choice().manifest_id(), &[file(3)])
            .expect("unchanged third file, wrong offset");
    let Command::Select(command) = first.request.command else {
        panic!("select")
    };
    first.plan = CommitPlan::select(
        first.plan.expected().expect("current"),
        command,
        input.choice(),
    )
    .expect("proposed");
    first.input = input;
    assert!(matches!(
        store.prepare_selection(first.request.clone(), &first.input),
        Err(StoreFailure::InvalidPlan)
    ));
    assert!(matches!(
        first.submit(&store, vec![payload(3, "Album/c")]),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(
        store.receipt(first.request.scope, command.request),
        Ok(None)
    );
    assert!(
        first
            .listing(&store)
            .expect("unreserved")
            .locations
            .is_none()
    );
    store.close()
}

#[test]
fn an_unrecorded_or_invalid_path_rolls_back_the_selection_and_all_claims() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let first = Choice::first(&store, request, plan);
    let mut missing = payload(3, "Album/c");
    missing.saved = None;
    let mut unknown = payload(3, "Album/c");
    unknown.saved.as_mut().expect("saved").identity = FileIdentity::new(99).expect("other object");
    for bad in [missing, unknown, payload(3, "c"), payload(3, "Album/../c")] {
        assert!(matches!(
            first.submit(&store, vec![bad]),
            Err(StoreError::InvalidPlan)
        ));
    }
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TRIGGER suppress_location BEFORE INSERT ON saved_files
           BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    let save = || first.submit(&store, vec![payload(3, "Album/c")]);
    assert!(matches!(save(), Err(StoreError::Corrupt)));
    assert_eq!(
        first.listing(&store).expect("unchanged").task,
        *first.plan.expected().expect("prior task")
    );
    for table in [
        "selections",
        "selection_members",
        "payloads",
        "payload_claims",
        "saved_files",
    ] {
        assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
    }
    db.execute_batch("DROP TRIGGER suppress_location")?;
    save()?;
    for sql in [
        "DELETE FROM saved_files",
        "UPDATE saved_files SET path='Album/d'",
        "UPDATE saved_files SET inode=zeroblob(16)",
        "INSERT OR REPLACE INTO saved_files SELECT * FROM saved_files",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
    store.close()
}

#[test]
fn a_missing_replaced_or_damaged_location_blocks_listing_and_reopen() -> Result<()> {
    for (guard, sql) in [
        (
            "protect_bound_file",
            "PRAGMA ignore_check_constraints=ON; UPDATE saved_files SET inode=zeroblob(15)",
        ),
        (
            "protect_bound_file",
            "PRAGMA ignore_check_constraints=ON; UPDATE saved_files SET inode=zeroblob(16)",
        ),
        ("protect_bound_file", "UPDATE saved_files SET inode=NULL"),
        ("retain_reserved_file", "DELETE FROM saved_files"),
        (
            "protect_bound_file",
            "UPDATE saved_files SET parent_token=x'00000000000000000000000000000001'",
        ),
        (
            "protect_bound_file",
            "UPDATE saved_files SET object_token=x'00000000000000000000000000000001'",
        ),
        (
            "protect_bound_file",
            "UPDATE saved_files SET inode=x'00000000000000000000000000000001'",
        ),
        (
            "protect_bound_file",
            "UPDATE saved_files SET path='Album/d'",
        ),
        (
            "protect_bound_file",
            "UPDATE saved_files SET digest=zeroblob(32)",
        ),
    ] {
        let (directory, mode, request, plan) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let first = Choice::first(&store, request, plan);
        first.submit(&store, vec![payload(3, "Album/c")])?;
        damage(&Connection::open(&path)?, guard, sql)?;
        assert!(
            matches!(first.listing(&store), Err(StoreFailure::Corrupt)),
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
