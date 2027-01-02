//! An incomplete display list invalidates the whole admission. A replay
//! must never change the names chosen by the winning request.

use super::*;
use ito_ports::sources::{FileName, TorrentNames};

mod saved;

fn named(title: &str) -> MetainfoBytes {
    let files = ["a", "c"]
        .into_iter()
        .zip([1, 3])
        .map(|(path, slot)| FileName {
            file_id: ito_domain::FileId::new(slot).expect("payload"),
            path: path.into(),
            bytes: slot,
        })
        .collect();
    envelope(ORIGINAL).with_names(std::sync::Arc::new(
        TorrentNames::new(title.into(), true, files).expect("display list"),
    ))
}

#[test]
fn suppressing_the_last_name_aborts_the_receipt_and_all_claims() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let db = Connection::open(&path)?;
    let submit = |title| {
        store.commit_files(
            request.clone(),
            plan.clone(),
            manifest(),
            Some(named(title)),
        )
    };
    db.execute_batch(
        "CREATE TRIGGER suppress_name BEFORE INSERT ON task_file_names
           WHEN NEW.file_id=3 BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(submit("aborted"), Err(StoreFailure::Corrupt));
    assert_acceptance(&db, 0);
    for table in ["task_titles", "task_file_names", "task_metainfo"] {
        assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
    }
    db.execute_batch("DROP TRIGGER suppress_name")?;
    let first = submit("first").expect("retry");
    assert_eq!(submit("other"), Ok(first));
    assert_acceptance(&db, 1);
    let titles = store.task_details(
        request.scope,
        &[(first.task, first.control_version, first.revision)],
    )?;
    assert_eq!(titles[0].title.as_deref(), Some("first"));
    let tasks = vec![
        (first.task, first.control_version, first.revision);
        ito_ports::watch::STATUS_ROWS + 1
    ];
    assert!(matches!(
        store.task_details(request.scope, &tasks),
        Err(StoreError::OutOfRange)
    ));
    for sql in [
        "DELETE FROM task_file_names",
        "UPDATE task_file_names SET path='rename'",
        "DELETE FROM task_titles",
        "UPDATE task_titles SET title='replace'",
        "INSERT OR REPLACE INTO task_file_names SELECT task_id,1,'b',1 FROM task_titles",
        "INSERT INTO task_file_names SELECT task_id,4,'extra',4 FROM task_titles",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
    store.close()
}

#[test]
fn a_damaged_name_never_becomes_an_authorized_file_on_reopen() -> Result<()> {
    for (guard, sql) in [
        (
            "retain_member_name",
            "DELETE FROM task_file_names WHERE file_id=1",
        ),
        (
            "protect_member_name",
            "UPDATE task_file_names SET path='aux' WHERE file_id=3",
        ),
        (
            "protect_member_name",
            "UPDATE task_file_names SET path='d' WHERE file_id=3",
        ),
        (
            "protect_member_name",
            "UPDATE task_file_names SET bytes=2 WHERE file_id=1",
        ),
        (
            "protect_counted_title",
            "PRAGMA ignore_check_constraints=ON; UPDATE task_titles SET file_digest=zeroblob(31)",
        ),
        (
            "protect_counted_title",
            "PRAGMA ignore_check_constraints=ON; UPDATE task_titles SET multi_file=2",
        ),
        (
            "protect_counted_title",
            "UPDATE task_titles SET title='other'",
        ),
    ] {
        let (directory, mode, request, plan) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let first = store
            .commit_files(request.clone(), plan, manifest(), Some(named("first")))
            .expect("admit");
        damage(&Connection::open(&path)?, guard, sql)?;
        assert!(
            matches!(
                store.file_listing(request.scope, first.task),
                Err(StoreFailure::Corrupt)
            ),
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
