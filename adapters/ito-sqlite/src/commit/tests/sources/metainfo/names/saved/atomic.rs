//! The complete initial choice is inseparable from its create and receipt.

use super::*;
use ito_domain::Start;
use ito_ports::{
    acceptance::HostTaskId,
    files::{AddStore, InitialSelection},
};

fn first() -> InitialSelection {
    InitialSelection {
        sharing: ito_ports::sharing::SharingIntent::new(
            &ito_domain::SharingPolicy::DuringDownload(ito_domain::SharingGoal::CONTINUOUS),
        ),
        host_task_id: HostTaskId::from_bytes([7; 16]),
        start: Start::Paused,
        all_files: false,
        input: SelectionInput::before_dispatch(
            &Layout(1),
            ManifestId::new(1).expect("layout"),
            &[file(1)],
        )
        .expect("first file"),
        metainfo: named("Album"),
    }
}

#[test]
fn a_bare_create_cannot_consume_an_add_plan_without_the_pinned_selection() -> Result<()> {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let plan = create.with_initial(first()).expect("initial plan");
    assert_eq!(
        store.commit(request.clone(), plan.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        store.commit_files(request, plan, manifest(), Some(named("Album"))),
        Err(StoreFailure::InvalidPlan)
    );
    assert_acceptance(&open::reader(&path)?, 0);
    store.close()
}

const GROUPS: &[(&str, i64)] = &[
    ("network_sources", 4),
    ("network_source_sets", 1),
    ("file_manifests", 1),
    ("artifacts", 1),
    ("file_claims", 1),
    ("task_metainfo", 1),
    ("task_file_names", 2),
    ("task_titles", 1),
    ("host_tasks", 1),
    ("sharing_intents", 1),
    ("content_layouts", 1),
    ("selections", 1),
    ("payloads", 1),
    ("payload_claims", 1),
    ("saved_files", 1),
    ("selection_members", 1),
    ("selection_heads", 1),
];

fn assert_group(db: &Connection, count: i64) {
    assert_acceptance(db, count);
    for (table, width) in GROUPS {
        let actual: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("count");
        assert_eq!(actual, count * width, "{table}");
    }
}

fn submit(db: &Connection, request: Request, plan: &CommitPlan) -> Result<Receipt> {
    let group = ManagedFiles {
        manifest: &manifest(),
        payloads: Some(&[payload(1, "Album/a")]),
        sources: Some(&sources(owner(request.clone(), plan), 1, 2)),
        metainfo: Some(&crate::sources::metainfo::Record::new(named("Album"))),
    };
    accept_with_files(db, &FixedClock, request, plan, Some(group))
}

#[test]
fn each_suppressed_group_write_aborts_an_add_and_a_lost_commit_replays_once() -> Result<()> {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let plan = create.clone().with_initial(first()).expect("one file");
    let db = open::writer(&path, mode)?;
    let reader = open::reader(&path)?;
    let mut writer = writer::WriteConnection::new(db)?;
    for table in GROUPS.iter().map(|(name, _)| *name).chain(["events"]) {
        writer.transaction(|db| {
            db.execute_batch(&format!("CREATE TEMP TRIGGER skip BEFORE INSERT ON {table} BEGIN SELECT RAISE(IGNORE); END;"))?;
            Ok(())
        }, Transaction::commit)?;
        let failed =
            writer.transaction(|db| submit(db, request.clone(), &plan), Transaction::commit);
        assert!(failed.is_err(), "failed to detect suppressed {table}");
        assert_group(&reader, 0);
        writer.transaction(
            |db| {
                db.execute_batch("DROP TRIGGER temp.skip;")?;
                Ok(())
            },
            Transaction::commit,
        )?;
    }
    let lost = writer
        .transaction(
            |db| submit(db, request.clone(), &plan),
            |tx| {
                assert_group(&tx, 1);
                assert_group(&reader, 0);
                tx.commit()?;
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                    None,
                ))
            },
        )
        .expect_err("lost reply");
    assert_eq!(StoreFailure::from(lost), StoreFailure::OutcomeUnknown);
    assert_group(&reader, 1);
    let receipt =
        writer.transaction(|db| submit(db, request.clone(), &plan), Transaction::commit)?;
    assert_eq!(receipt.sequence.get(), 1);
    let changed = create
        .clone()
        .with_initial(InitialSelection {
            sharing: Default::default(),
            ..first()
        })
        .expect("changed policy");
    assert!(matches!(
        writer.transaction(
            |db| submit(db, request.clone(), &changed),
            Transaction::commit
        ),
        Err(StoreError::RequestConflict)
    ));
    let conflict = create
        .clone()
        .with_initial(InitialSelection {
            start: Start::Run,
            ..first()
        })
        .expect("changed start");
    assert!(matches!(
        writer.transaction(
            |db| submit(db, request.clone(), &conflict),
            Transaction::commit
        ),
        Err(StoreError::RequestConflict)
    ));
    drop(writer);
    drop(reader);
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.added(request.scope, root(), &[target()], &first(), true),
        Ok(Some((receipt, owner(request.clone(), &plan))))
    );
    assert_eq!(
        store.commit_sourced_files(
            request.clone(),
            create,
            manifest(),
            sources(owner(request, &plan), 1, 2),
            Some(named("Album"))
        ),
        Err(StoreFailure::RequestConflict)
    );
    assert_group(&open::reader(&path)?, 1);
    store.close()
}

fn cut(committed: bool, test: &str) -> Result<()> {
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let (mode, request, create) = reserve_at(path);
        let plan = create.with_initial(first()).expect("initial plan");
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let accepted = submit(&tx, request, &plan)?;
        assert_eq!(accepted.sequence.get(), 1);
        assert_group(&tx, 1);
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
        let result = store
            .added(scope, root(), &[target()], &first(), true)
            .expect("replay");
        assert_eq!(result.is_some(), committed);
        if let Some((receipt, binding)) = result {
            assert_eq!(receipt.task, binding.task);
            assert_eq!(receipt.sequence.get(), 1);
            let task = store
                .task(scope, receipt.task)
                .expect("authorized")
                .expect("committed");
            assert_eq!(task.desired(), ito_domain::Desired::Paused);
            assert_eq!(task.latest_selection(), Some(first().input.choice().key()));
        }
        assert_group(&open::reader(&path)?, i64::from(committed));
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_kill_before_add_commit_leaves_no_choice_or_key() -> Result<()> {
    cut(false, "a_kill_before_add_commit_leaves_no_choice_or_key")
}

#[test]
fn a_kill_after_add_commit_keeps_the_choice_even_before_the_reply() -> Result<()> {
    cut(
        true,
        "a_kill_after_add_commit_keeps_the_choice_even_before_the_reply",
    )
}
