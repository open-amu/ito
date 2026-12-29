//! Existing bitmaps remain candidates for recheck even when the last
//! checkpoint event is gone or a replacement writer has no seal yet.

mod damage;

use super::{CURRENT, existing_mode, fixtures};
use crate::{Result, SqliteStore};
use ito_domain::{Creation, Desired, SelectionProgress, TaskId};
use ito_ports::{
    acceptance::{AcceptanceStore, PrincipalId},
    checkpoint::CheckpointStore,
    clock::Clock,
    store::StoreFailure,
    watch::{Filter, Projection, WatchStore},
};
use std::num::NonZeroU16;

struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> u64 {
        150
    }
}

#[test]
fn reopening_v14_preserves_the_seal_handoffs_and_pruned_pause() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v14_checkpoints(&path)?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
        let scope = store.authorize(PrincipalId::new(3).expect("owner"))?;
        let snapshot = store.snapshot(scope, Filter::All).expect("all tasks");
        assert_eq!(snapshot.rows.len(), 5);
        // Startup records the unanswered replacement as uncertain exactly once.
        assert_eq!(snapshot.high_water, 40);
        let changes = store
            .scan(scope, Filter::All, 34, NonZeroU16::new(6).expect("page"))
            .expect("events")
            .changes;
        assert_eq!(changes.len(), 6);
        assert!(changes.iter().all(|event| event.progress.is_none()));
        for row in snapshot.rows {
            let task = store.task(scope, row.task).expect("owner").expect("task");
            assert_eq!(task.recorded_progress(), None);
            assert_eq!(row.progress, None);
            assert_eq!(row, Projection::from_task(&task, row.sequence));
        }
        let read = |suffix: u64| {
            let task_id = TaskId::new((11 << 32) | suffix).expect("task");
            store.task(scope, task_id).expect("owner").expect("task")
        };
        let paused = read(42);
        assert_eq!(paused.desired(), Desired::Paused);
        assert!(paused.writers().all_paused());
        assert!(read(44).is_released());
        let sealed = read(45);
        assert_eq!(sealed.desired(), Desired::Run);
        for (task, serial, verified) in [(&paused, 2, [true, true]), (&sealed, 1, [true, false])] {
            let saved = store
                .checkpoint(store.history, task)
                .expect("read")
                .expect("seal");
            assert_eq!(saved.serial().get(), serial);
            assert_eq!(saved.verified(), verified);
        }
        let retired = read(46);
        assert_eq!(retired.creation(), Creation::Ready);
        assert!(retired.needs_full_recheck());
        assert_eq!(retired.checkpoint_serial(), None);
        let inherited = read(47);
        assert!(matches!(inherited.creation(), Creation::Uncertain(_)));
        assert!(inherited.rechecking());
        assert!(!inherited.needs_full_recheck());
        assert_eq!(
            store.candidates(store.history, &inherited),
            Err(StoreFailure::StalePlan)
        );
        store.read(|db| {
            assert!(
                db.prepare(
                    "SELECT 1 FROM restart_sources s JOIN claims c USING(execution_id)
                JOIN checkpoints k ON k.execution_id=s.source AND k.serial=s.serial
                WHERE s.execution_id=?1 AND s.source=?2 AND k.verified=X'03'"
                )?
                .exists([
                    inherited.execution().id.get(),
                    inherited.execution().task.get()
                ])?
            );
            assert!(
                db.prepare(
                    "SELECT 1 FROM retirement_links r JOIN claims c USING(execution_id)
                WHERE r.execution_id=?1 AND r.meter_execution=?2 AND r.meter_serial=1"
                )?
                .exists([retired.execution().id.get(), retired.execution().task.get()])?
            );
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
                CURRENT
            );
            assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
            Ok(())
        })?;
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_sharing_change_seals_the_first_record_and_survives_event_pruning() -> Result<()> {
    use ito_domain::Completion;
    for (second, completion, bytes) in [
        (false, Completion::Incomplete, 16_384),
        (true, Completion::AllVerified, 32_768),
    ] {
        let expected = SelectionProgress::new(completion, bytes, 32_768).expect("two pieces");
        check_first_seal(second, expected)?;
    }
    Ok(())
}

fn check_first_seal(second: bool, expected: SelectionProgress) -> Result<()> {
    use ito_domain::{CheckpointSerial, SharingPolicy};
    use ito_ports::{
        checkpoint::{Capture, Checkpoint},
        sharing::SharingStore,
        store::CommitPlan,
    };
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v14_checkpoints(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let task_id = TaskId::new((11 << 32) | 45).expect("sealed task");
    let scope = store.authorize(PrincipalId::new(3).expect("owner"))?;
    let before = store.task(scope, task_id).expect("owner").expect("task");
    assert_eq!(before.completion(), None);
    let previous = store
        .checkpoint(store.history, &before)
        .expect("read")
        .expect("old slot");
    let snapshot = Checkpoint::new(
        CheckpointSerial::new(2).expect("second slot"),
        previous.binding(),
        previous.selection().clone(),
        Capture {
            format: previous.format().clone(),
            verified: vec![true, second],
            downloaded_bytes: 0,
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: false,
        },
        previous.baseline().clone(),
    )
    .expect("capture");
    let plan = CommitPlan::configure_sharing(&before, snapshot.clone(), SharingPolicy::Disabled)
        .expect("policy");
    assert_eq!(store.save_sharing(store.history, plan.clone()), Ok(()));
    assert_eq!(
        store.save_sharing(store.history, plan.clone()),
        Err(StoreFailure::StalePlan)
    );
    store.close()?;
    for pruned in [false, true] {
        if pruned {
            rusqlite::Connection::open(&path)?.execute("DELETE FROM events", [])?;
        }
        let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
        let task = store.task(scope, task_id).expect("owner").expect("task");
        assert_eq!(&task, plan.next());
        assert_eq!(task.progress(), Some(expected));
        assert_eq!(
            store.checkpoint(store.history, &task),
            Ok(Some(snapshot.clone()))
        );
        let filter = Filter::Task(task_id);
        let rows = store.snapshot(scope, filter).expect("snapshot");
        assert_eq!(rows.high_water, 41);
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].progress, Some(expected));
        let replay = store.scan(scope, filter, 40, NonZeroU16::MAX);
        if pruned {
            assert!(matches!(replay, Err(StoreFailure::CursorExpired)));
        } else {
            assert_eq!(replay.expect("replay").changes, rows.rows);
        }
        store.close()?;
    }
    Ok(())
}
