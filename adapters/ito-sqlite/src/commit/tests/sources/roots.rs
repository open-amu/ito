//! A count used for admission must come from a valid root and group,
//! even before a worker tries to acquire physical custody.

mod overlap;
mod startup;

use super::*;
use ito_ports::{acceptance::Remove, files::ManifestHeader, store::History};

fn check(
    store: &SqliteStore,
    history: History,
    roots: &[FileIdentity],
) -> std::result::Result<(), StoreFailure> {
    store
        .read(|db| {
            crate::authority::check_history(db, history)?;
            crate::files::check_claimed_roots(db, roots)
        })
        .map_err(Into::into)
}

#[test]
fn a_damaged_header_cannot_set_the_admission_budget() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let receipt = store
        .commit_files(request, plan, manifest(), None)
        .expect("managed task");
    let db = Connection::open(&path)?;
    db.execute_batch(
        "DROP TRIGGER protect_manifest_update;
         PRAGMA ignore_check_constraints=ON;",
    )?;
    let history = store.history();
    for change in [
        "file_count=0",
        "file_count=2",
        "file_count=257",
        "file_count=9223372036854775807",
        "file_count=1,root_token=zeroblob(16)",
        "root_token=zeroblob(15)",
        "root_token=container_token",
    ] {
        db.execute(&format!("UPDATE file_manifests SET {change}"), [])?;
        assert_eq!(
            store.manifest_header(history, receipt.task),
            Err(StoreFailure::Corrupt),
            "{change}"
        );
        assert_eq!(
            check(&store, history, &[root()]),
            Err(StoreFailure::Corrupt),
            "{change}"
        );
    }
    store.close()
}

fn second_claim(
    store: &SqliteStore,
    request: Request,
    plan: &CommitPlan,
    other: FileIdentity,
) -> TaskId {
    let command = Create {
        request: RequestId::new(5).expect("second request"),
        download: Download {
            source: SourceId::new(7).expect("other source"),
            output: OutputId::new(8).expect("other output"),
        },
    };
    let second = Request {
        command: Command::Create(command),
        ..request
    };
    let Admission::Create {
        task, execution, ..
    } = store.prepare(second.clone()).expect("reserve")
    else {
        unreachable!("fresh request");
    };
    let assignment = Assignment {
        task,
        execution,
        session: plan.next().execution().session,
    };
    let group = Manifest {
        root: other,
        container: FileIdentity::new(20).expect("other container"),
        artifacts: (0..2000)
            .map(|index| Artifact {
                target: Target {
                    path: format!("file{index}"),
                    kind: FileKind::Payload,
                },
                key: format!("file{index}"),
                identity: FileIdentity::new(21 + index as u128).expect("other artifact"),
            })
            .collect(),
    };
    store
        .commit_files(second, CommitPlan::create(command, assignment), group, None)
        .expect("second root");
    task
}

#[test]
fn every_claim_needs_its_own_registered_root_through_release() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let history = store.history();
    let other = FileIdentity::new(u128::MAX).expect("second root");
    assert_eq!(check(&store, history, &[]), Ok(()));
    let receipt = store
        .commit_files(request.clone(), plan.clone(), manifest(), None)
        .expect("first root");
    let task = second_claim(&store, request.clone(), &plan, other);
    assert_eq!(
        store.manifest_header(history, task),
        Ok(ManifestHeader {
            root: other,
            target_count: 2000,
            slot_count: 0,
        })
    );
    for registered in [&[][..], &[root()], &[other]] {
        assert_eq!(
            check(&store, history, registered),
            Err(StoreFailure::Unauthorized)
        );
    }
    assert_eq!(check(&store, history, &[other, root()]), Ok(()));
    assert_acceptance(&open::reader(&path)?, 2);
    release(&store, request.clone(), &plan, receipt)?;
    store.close()?;
    assert_eq!(check(&store, history, &[]), Err(StoreFailure::Closed));
    assert_eq!(
        store.manifest_header(history, task),
        Err(StoreFailure::Closed)
    );

    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(check(&store, history, &[other]), Ok(()));
    assert_eq!(check(&store, history, &[root(), other]), Ok(()));
    assert_eq!(
        store.manifest_header(history, receipt.task),
        Ok(ManifestHeader {
            root: root(),
            target_count: 1,
            slot_count: 0,
        })
    );
    assert!(matches!(
        store.manifest(history, receipt.task),
        Err(StoreFailure::StalePlan)
    ));
    assert_eq!(
        store.prepare_files(request.clone(), root(), vec![target()], None),
        Ok(Admission::Replay(receipt))
    );
    assert_eq!(
        store.prepare_files(request, other, vec![target()], None),
        Err(StoreFailure::RequestConflict)
    );
    store.close()
}

fn release(
    store: &SqliteStore,
    request: Request,
    plan: &CommitPlan,
    receipt: Receipt,
) -> Result<()> {
    let command = Remove {
        request: RequestId::new(6).expect("remove"),
        task: receipt.task,
        expected: receipt.control_version,
    };
    let remove = CommitPlan::remove(plan.next(), command).expect("remove");
    let release = CommitPlan::release(remove.next()).expect("no writer");
    store
        .commit(
            Request {
                command: Command::Remove(command),
                ..request
            },
            remove,
        )
        .expect("remove");
    assert_eq!(
        check(
            store,
            store.history(),
            &[FileIdentity::new(u128::MAX).expect("other root")]
        ),
        Err(StoreFailure::Unauthorized)
    );
    assert!(store.writer.transact(move |db| release_with_files(
        db,
        &release,
        Some(&manifest())
    ))?);
    Ok(())
}

#[test]
fn a_bare_claim_cannot_disappear_from_a_managed_open() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let history = store.history();
    let mut stale = history;
    stale.epoch = StoreEpoch::new(3).expect("other epoch");
    let task = plan.next().execution().task;
    assert_eq!(check(&store, stale, &[]), Err(StoreFailure::WrongEpoch));
    assert_eq!(
        store.manifest_header(stale, task),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        store.manifest_header(history, task),
        Err(StoreFailure::InvalidPlan)
    );
    store.commit(request, plan).expect("synthetic claim");
    assert_eq!(
        store.manifest_header(history, task),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        check(&store, history, &[root()]),
        Err(StoreFailure::InvalidPlan)
    );
    assert_acceptance(&open::reader(&path)?, 1);
    store.close()
}

#[test]
fn a_lost_claim_or_inactive_execution_is_not_a_release() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    store
        .commit_files(request, plan, manifest(), None)
        .expect("accepted");
    let db = Connection::open(&path)?;
    db.execute("UPDATE executions SET active=0", [])?;
    assert_eq!(
        check(&store, store.history(), &[root()]),
        Err(StoreFailure::Corrupt)
    );
    db.execute_batch("UPDATE executions SET active=1; DELETE FROM claims;")?;
    assert_eq!(
        check(&store, store.history(), &[]),
        Err(StoreFailure::Corrupt)
    );
    store.close()
}
