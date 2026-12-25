//! The first new checkpoint after a v7 upgrade must compare the existing
//! layout and publish the row, task revision and event in one transaction.

use super::{TASK, assert_history, assert_no_restart, existing_mode, fixtures};
use crate::{Result, SqliteStore, projection};
use ito_domain::{
    Binding, CheckpointSerial, FileManifest, Generation, InstanceEpoch, LayoutEntry, Selection,
    SharingSample, SharingStats, Task, TaskId,
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, CheckpointStore, DriverFormat},
    clock::Clock,
    store::{CommitPlan, StoreFailure},
};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        108
    }
}

fn read(store: &SqliteStore) -> Result<Task> {
    let task = TaskId::new(TASK).expect("task");
    Ok(store
        .read(|db| projection::task(db, task))?
        .expect("live task"))
}

fn first(binding: Binding, choice: Selection) -> Checkpoint {
    let observation = Capture {
        format: DriverFormat::new("fixture/1").expect("driver format"),
        verified: vec![false, true],
        downloaded_bytes: 16_384,
        uploaded_bytes: 0,
        active_ms: 0,
        needs_recheck: false,
    };
    let stats = SharingStats::new(SharingSample {
        binding,
        monotonic_ms: 52,
        downloaded_bytes: observation.downloaded_bytes,
        uploaded_bytes: 0,
    });
    Checkpoint::new(
        CheckpointSerial::new(1).expect("first serial"),
        binding,
        choice,
        observation,
        ito_ports::checkpoint::MeterBaseline::Open(stats),
    )
    .expect("capture")
}

#[test]
fn first_capture_checks_the_v7_layout_and_publishes_nothing_until_the_event_commits() -> Result<()>
{
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("state.db");
    fixtures::v7_paused_selection(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let history = store.history;
    let paused = read(&store)?;
    let binding = paused.writers().bindings().next().expect("writer");
    let (choice, _, _) = store.group(history, &paused).expect("held selection");
    assert_eq!(store.checkpoint(history, &paused), Ok(None));

    // The manifest ID, file ID, selection key and piece count all match.
    // The last piece is one byte shorter than the committed layout.
    let manifest_id = choice.manifest_id();
    let layout = [LayoutEntry::Payload {
        file_id: choice.files()[0],
        bytes: 32_767,
    }];
    let other = FileManifest::new(manifest_id, 16_384, &layout).expect("alternate layout");
    let wrong = Selection::new(&other, manifest_id, choice.files()).expect("alternate choice");
    assert_eq!(choice.key(), wrong.key());
    let changed = CommitPlan::checkpoint(&paused, first(binding, wrong)).expect("same key");
    assert_eq!(
        store.save_checkpoint(history, changed),
        Err(StoreFailure::InvalidPlan)
    );

    let snapshot = first(binding, choice);
    let plan = CommitPlan::checkpoint(&paused, snapshot.clone()).expect("valid plan");
    store.writer.transact(|db| {
        db.execute_batch(
            "CREATE TEMP TRIGGER skip_checkpoint BEFORE INSERT ON events
             WHEN NEW.kind='checkpoint' BEGIN SELECT RAISE(IGNORE); END;",
        )?;
        Ok(())
    })?;
    assert_eq!(
        store.save_checkpoint(history, plan.clone()),
        Err(StoreFailure::Corrupt)
    );
    assert_eq!(read(&store)?, paused);
    store.read(assert_history)?;
    store.read(assert_no_restart)?;
    store.writer.transact(|db| {
        db.execute_batch("DROP TRIGGER temp.skip_checkpoint")?;
        Ok(())
    })?;
    assert_eq!(store.save_checkpoint(history, plan.clone()), Ok(()));
    assert_eq!(
        store.save_checkpoint(history, plan.clone()),
        Err(StoreFailure::StalePlan)
    );
    store.close()?;

    let reopened = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let saved = read(&reopened)?;
    assert_eq!(&saved, plan.next());
    assert_eq!(reopened.checkpoint(history, &saved), Ok(Some(snapshot)));
    reopened.read(|db| {
        assert!(
            db.prepare(
                "SELECT 1 FROM events WHERE seq=8 AND revision=8 AND kind='checkpoint'
               AND control_version=3 AND paused=1 AND selection_status='confirmed'
               AND (SELECT count(*) FROM checkpoints)=1
               AND NOT EXISTS (SELECT 1 FROM restarts)",
            )?
            .exists([])?
        );
        Ok(())
    })?;
    reopened.close()
}

#[test]
fn a_v7_task_can_handoff_once_and_a_lost_first_reply_never_regrants_creation() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("state.db");
    fixtures::v7_paused_selection(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let history = store.history;
    let paused = read(&store)?;
    let binding = paused.writers().bindings().next().expect("writer");
    let (choice, _, _) = store.group(history, &paused).expect("held selection");
    let snapshot = first(binding, choice);
    let save = CommitPlan::checkpoint(&paused, snapshot.clone()).expect("valid checkpoint");
    assert_eq!(store.save_checkpoint(history, save), Ok(()));
    let mut fresh = binding.attempt;
    fresh.execution.id = store.next_execution(history).expect("fresh execution");
    fresh.execution.generation = Generation::new(2).expect("next generation");
    fresh.execution.session.epoch = InstanceEpoch::new(7).expect("new session");
    let plan = CommitPlan::restart(&read(&store)?, &snapshot, fresh).expect("paused restart");

    // Exercise the SQL transaction alone. No host dispatches a driver
    // call or acquires a real path for this historical fixture.
    let grant = plan.clone();
    store
        .writer
        .transact(move |db| crate::commit::restart(db, &grant))?;
    assert_eq!(&read(&store)?, plan.next());
    store.close()?;

    let reopened = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let uncertain = plan
        .next()
        .mark_uncertain(fresh)
        .expect("lost create reply");
    assert_eq!(read(&reopened)?, uncertain);
    reopened.read(|db| {
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(
            db.prepare(
                "SELECT 1 FROM restarts r JOIN claims c USING(execution_id)
               JOIN file_claims f USING(execution_id) JOIN inventories i USING(execution_id)
               JOIN outbox o USING(execution_id)
             WHERE r.origin=?1 AND r.execution_id=?2 AND r.serial=1 AND o.state='uncertain'
               AND o.last_attempt=1 AND i.attempt=1
               AND (SELECT count(*) FROM claims)=1
               AND (SELECT count(*) FROM file_claims)=1
               AND (SELECT count(*) FROM events WHERE kind='restart')=1",
            )?
            .exists([TASK, fresh.execution.id.get()])?
        );
        Ok(())
    })?;
    reopened.close()
}
