//! Registration order is durable even when a task is paused or its
//! writer is replaced. A retry can only own one place.

mod interruption;

use super::*;
use ito_domain::TaskId;

fn order(db: &Connection) -> Result<Vec<TaskId>> {
    let mut query = db.prepare("SELECT task_id FROM task_queue WHERE moving=0 ORDER BY place")?;
    let mut rows = query.query([])?;
    let mut tasks = Vec::new();
    while let Some(row) = rows.next()? {
        tasks.push(TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?);
    }
    Ok(tasks)
}

fn append(store: &SqliteStore, original: Request, number: u64) -> TaskId {
    let command = Create {
        request: RequestId::new(number).expect("request"),
        download: Download {
            source: SourceId::new(number).expect("source"),
            output: OutputId::new(number).expect("output"),
        },
    };
    let request = Request {
        command: Command::Create(command),
        ..original
    };
    let Admission::Create {
        task, execution, ..
    } = store.prepare(request.clone()).expect("reserve")
    else {
        unreachable!("new request");
    };
    let plan = CommitPlan::create(
        command,
        Assignment {
            task,
            execution,
            session: Session {
                instance: InstanceId::new(number).expect("instance"),
                epoch: InstanceEpoch::new(number).expect("epoch"),
            },
        },
    );
    let receipt = store
        .commit(request.clone(), plan.clone())
        .expect("new task");
    assert_eq!(store.commit(request, plan), Ok(receipt));
    task
}

#[test]
fn each_creation_owns_one_place_after_replay_and_reopening() -> Result<()> {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let first = store.commit(request.clone(), create).expect("create");
    let expected = [
        first.task,
        append(&store, request.clone(), 10),
        append(&store, request, 11),
    ];
    let db = Connection::open(&path)?;
    assert_eq!(order(&db)?, expected);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(order(&db)?, expected);
    assert_acceptance(&db, 3);
    store.close()
}

#[test]
fn move_reorders_only_the_interval_and_rechecks_the_named_owner() -> Result<()> {
    use crate::projection::queue;
    use ito_ports::acceptance::QueueMove::*;
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let a = store.commit(request.clone(), create).expect("create").task;
    let b = append(&store, request.clone(), 10);
    let c = append(&store, request.clone(), 11);
    let d = append(&store, request.clone(), 12);
    let foreign = store
        .authorize(PrincipalId::new(19).expect("foreign"))
        .expect("grant");
    let hidden = append(
        &store,
        Request {
            scope: foreign,
            window: store
                .issue_window(foreign, NonZeroU32::new(10).expect("ttl"))
                .expect("window"),
            ..request
        },
        13,
    );
    let mut db = Connection::open(&path)?;
    let tx = db.transaction()?;
    let scope = request.scope;
    for (task, movement, wanted) in [
        (d, Front, [d, a, b, c, hidden]),
        (d, Before(c), [a, b, d, c, hidden]),
        (c, Before(a), [c, a, b, d, hidden]),
        (b, Back, [c, a, d, hidden, b]),
        (b, Before(d), [c, a, b, d, hidden]),
    ] {
        let change = queue::change(&tx, scope, task, movement)?.expect("changed");
        change.apply(&tx)?;
        assert_eq!(order(&tx)?, wanted);
        assert!(queue::change(&tx, scope, task, movement)?.is_none());
        queue::validate(&tx)?;
    }
    assert!(matches!(
        queue::change(&tx, scope, a, Before(hidden)),
        Err(StoreError::Unauthorized)
    ));
    assert!(matches!(
        queue::change(&tx, scope, hidden, Front),
        Err(StoreError::Unauthorized)
    ));
    assert!(matches!(
        queue::change(&tx, scope, b, Before(b)),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(order(&tx)?, [c, a, b, d, hidden]);
    tx.execute("UPDATE task_queue SET moving=1 WHERE task_id=?1", [a.get()])?;
    assert!(matches!(queue::validate(&tx), Err(StoreError::Corrupt)));
    tx.rollback()?;
    assert_eq!(order(&db)?, [a, b, c, d, hidden]);
    store.close()
}

#[test]
fn an_edit_cannot_borrow_a_creation_receipt_or_a_future_queue_position() -> Result<()> {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let receipt = store.commit(request, create).expect("created");
    let db = Connection::open(&path)?;
    // Even valid operands and a creation receipt never authorize a move.
    assert_eq!(
        db.query_row("SELECT count(*) FROM task_edits", [], |r| r
            .get::<_, usize>(0))?,
        0
    );
    assert!(
        db.execute(
            "INSERT INTO task_edits(task_id, control_version, operation_id, kind, operand, digest)
         VALUES (?1,2,?2,'queue',zeroblob(9),zeroblob(32))",
            [receipt.task.get(), receipt.operation.get()]
        )
        .is_err()
    );
    assert_eq!(order(&db)?, [receipt.task]);
    assert_acceptance(&db, 1);
    store.close()
}

#[test]
fn every_task_edit_requires_its_own_exact_operands_and_encoding() -> Result<()> {
    use crate::projection::settings::{decode, encode};
    use ito_domain::{ExecutionId, ManifestId, SelectionKey, SelectionVersion, TaskLimits};
    use ito_ports::{
        acceptance::{QueueMove, TaskSetting},
        files::FilePreference,
    };
    let before = TaskId::new(23).expect("anchor");
    for setting in [
        TaskSetting::Trackers(ito_ports::sources::TrackerBatch::of(None)),
        TaskSetting::Trackers(ito_ports::sources::TrackerBatch::new(128, [5; 32]).expect("full")),
        TaskSetting::Queue(QueueMove::Front),
        TaskSetting::Queue(QueueMove::Back),
        TaskSetting::Queue(QueueMove::Before(before)),
        TaskSetting::Limits(TaskLimits::default()),
        TaskSetting::Limits(TaskLimits::new(Some(16), None, Some(1)).expect("caps")),
        TaskSetting::Files {
            execution: ExecutionId::new(23).expect("execution"),
            selection: SelectionKey {
                manifest_id: ManifestId::new(12).expect("manifest"),
                selection_version: SelectionVersion::INITIAL,
            },
            first: FilePreference::from_bytes([0x81; 32]),
        },
    ] {
        let (kind, bytes) = encode(setting.clone())?;
        assert_eq!(decode(kind, &bytes)?, setting);
        for length in 0..bytes.len() {
            assert!(matches!(
                decode(kind, &bytes[..length]),
                Err(StoreError::Corrupt)
            ));
        }
        assert!(matches!(
            decode("unknown", &bytes),
            Err(StoreError::Corrupt)
        ));
    }
    for (kind, bytes) in [
        ("queue", vec![0xff; 9]),
        ("queue", vec![2, 0, 0, 0, 0, 0, 0, 0, 0]),
        ("queue", vec![0, 0, 0, 0, 0, 0, 0, 0, 1]),
        ("limits", vec![0xff; 12]),
        ("files", vec![0; 56]),
    ] {
        assert!(matches!(decode(kind, &bytes), Err(StoreError::Corrupt)));
    }
    Ok(())
}

#[test]
fn the_host_can_coalesce_a_move_or_limits_only_on_the_authorized_version() -> Result<()> {
    use ito_ports::acceptance::{QueueMove, TaskSetting};
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = create.next().clone();
    store.commit(request.clone(), create).expect("create");
    let second = append(&store, request.clone(), 10);
    let foreign = store
        .authorize(PrincipalId::new(17).expect("other"))
        .expect("grant");
    for (setting, changed) in [
        (TaskSetting::Queue(QueueMove::Front), false),
        (TaskSetting::Queue(QueueMove::Before(second)), false),
        (TaskSetting::Queue(QueueMove::Back), true),
        (TaskSetting::Limits(Default::default()), false),
        (
            TaskSetting::Limits(ito_domain::TaskLimits::new(Some(2), None, None).expect("caps")),
            true,
        ),
    ] {
        assert_eq!(
            store.setting_changes(request.scope, &task, setting.clone()),
            Ok(changed)
        );
        assert_eq!(
            store.setting_changes(foreign, &task, setting.clone()),
            Err(StoreFailure::Unauthorized)
        );
        let paused = task
            .pause(task.execution().task, task.control_version())
            .expect("later");
        assert_eq!(
            store.setting_changes(request.scope, &paused, setting),
            Err(StoreFailure::StalePlan)
        );
    }
    let db = Connection::open(&path)?;
    assert_acceptance(&db, 2);
    store.close()
}

#[test]
fn an_unpaired_operation_or_header_cannot_masquerade_as_an_edit() -> Result<()> {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    store.commit(request, create).expect("create");
    store.close()?;
    let mut db = Connection::open(path)?;
    for damage in [
        "UPDATE receipts SET fingerprint=X'0900000000000000010000000000000001'",
        "UPDATE operations SET kind='configure_task'",
        "DELETE FROM task_queue",
    ] {
        let tx = db.transaction()?;
        crate::projection::settings::validate(&tx)?;
        assert_eq!(tx.execute(damage, [])?, 1);
        assert!(
            matches!(
                crate::projection::settings::validate(&tx),
                Err(StoreError::Corrupt)
            ),
            "{damage}"
        );
        tx.rollback()?;
    }
    Ok(())
}
