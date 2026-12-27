//! A real checkpoint handoff leaves two generations with independent
//! selection histories, while only the new binding still owns the claim.

use crate::{OpenMode, Result, SqliteStore, StoreError, commit, projection};
use ito_domain::{
    Binding, BindingId, CheckpointSerial, Generation, InstanceEpoch, SharingSample, SharingStats,
    Task, TaskId,
};
use ito_ports::{
    acceptance::{Authorization, PrincipalId, Scope},
    checkpoint::{Capture, Checkpoint, CheckpointStore, DriverFormat},
    clock::Clock,
    store::{CommitPlan, ProfileId, SelectionRejection, StoreEpoch},
};
use rusqlite::Connection;
use std::path::Path;

pub(super) struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        100
    }
}

pub(crate) struct Handoff {
    pub(crate) store: SqliteStore,
    pub(crate) scope: Scope,
    pub(crate) retired: Binding,
    pub(crate) current: Binding,
}

pub(crate) fn handoff(path: &Path) -> Result<Handoff> {
    let scope = Scope {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("epoch"),
        principal: PrincipalId::new(1).expect("owner"),
        authorization: Authorization::new(1).expect("grant"),
    };
    let mode = OpenMode::Create {
        profile: scope.profile,
        epoch: scope.epoch,
    };
    let store = SqliteStore::open(path, mode, FixedClock)?;
    store.writer.transact(prepare)?;
    let (retired, current) = restart(&store)?;
    Ok(Handoff {
        store,
        scope,
        retired,
        current,
    })
}

fn current(db: &Connection) -> Result<Task> {
    projection::task(db, TaskId::new(1).expect("task"))?.ok_or(StoreError::Corrupt)
}

fn prepare(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!(
        "../../control/tests/fixtures/pending_selection.sql"
    ))?;
    let task = current(db)?;
    crate::sources::metainfo::insert(db, task.execution().task, None)?;
    let binding = task.writers().bindings().next().expect("writer");
    let key = task.selection().expect("pending").key();
    db.execute_batch(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         VALUES(1,4,7,'select','not_applied',8,1);"
    )?;
    commit::selection_not_applied(db, &task, binding, key, SelectionRejection::NotApplied)?;
    db.execute_batch(
        "INSERT INTO operations VALUES(3,1,1,'select'),(4,1,1,'pause');
         INSERT INTO selections VALUES(4,8,2,3,1);
         INSERT INTO selection_members VALUES(4,2,x'000000000000000b');
         UPDATE selection_heads SET selection_version=2,pending_version=2;
         INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         VALUES(1,4,7,'select','applied',8,2);
         UPDATE selection_heads SET confirmed_version=2,pending_version=NULL,confirmations=1;
         UPDATE tasks SET control_version=4,revision=9,updated_seq=9,
                          desired='paused',pause_requests=1,pause_changes=1;
         UPDATE bindings SET paused=1;
         UPDATE event_cursor SET high_water=9;
         INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,
                            manifest_id,selection_version,selection_status,latest_selection_version)
         VALUES(6,1,6,3,'select','run','bound',0,0,8,2,'pending',2),
               (7,1,7,3,'selection_confirmed','run','bound',0,0,8,2,'confirmed',2),
               (8,1,8,4,'pause','paused','bound',0,0,8,2,'confirmed',2),
               (9,1,9,4,'paused','paused','bound',0,1,8,2,'confirmed',2);"
    )?;
    Ok(())
}

fn restart(store: &SqliteStore) -> Result<(Binding, Binding)> {
    let history = store.history;
    let paused = store.read(current)?;
    let binding = paused.writers().bindings().next().expect("writer");
    let (choice, _, _) = store.group(history, &paused).expect("held choice");
    let saved = Checkpoint::new(
        CheckpointSerial::new(1).expect("first"),
        binding,
        choice,
        Capture {
            format: DriverFormat::new("fixture/1").expect("format"),
            verified: vec![false; 3],
            downloaded_bytes: 0,
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: false,
        },
        ito_ports::checkpoint::MeterBaseline::Open(SharingStats::new(SharingSample {
            binding,
            monotonic_ms: 1,
            downloaded_bytes: 0,
            uploaded_bytes: 0,
        })),
    )
    .expect("capture");
    let save = CommitPlan::checkpoint(&paused, saved.clone()).expect("save");
    store.save_checkpoint(history, save).expect("checkpoint");
    let mut attempt = binding.attempt;
    attempt.execution.id = store.next_execution(history).expect("execution");
    attempt.execution.generation = Generation::new(2).expect("generation");
    attempt.execution.session.epoch = InstanceEpoch::new(7).expect("session");
    let grant = CommitPlan::restart(&store.read(current)?, &saved, attempt).expect("restart");
    store.writer.transact(move |db| {
        commit::restart(db, &grant)?;
        let fresh = Binding {
            attempt,
            id: BindingId::new(9).expect("replacement"),
        };
        let bind = CommitPlan::bind(&current(db)?, fresh).expect("bind");
        commit::transition(db, &bind, None)?;
        commit::control_reply(db, &current(db)?, fresh, true)?;
        Ok((binding, fresh))
    })
}
