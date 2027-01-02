//! Start from an ordinary admitted torrent. Reproduce the transaction
//! boundary without depending on the command planner's coalescing.

use crate::{Result, SqliteStore, StoreError, fixture::TempDir, projection, sources};
use ito_domain::{
    ControlVersion, Download, InstanceEpoch, InstanceId, OutputId, RequestId, Revision, Session,
    SourceId, TaskId,
};
use ito_ports::{
    acceptance::{
        Admission, Assignment, Command, Create, OperationId, PrincipalId, Receipt, Request, Scope,
        TaskSetting, WindowId,
    },
    clock::Clock,
    files::{Artifact, FileIdentity, FileKind, FileStore, Manifest, Target},
    sources::{
        ContentId, MetainfoBytes, SealedEntry, SealedSources, SourceBinding, SourceKind,
        SourceStore, TrackerBatch,
    },
    store::CommitPlan,
};
use rusqlite::{Connection, params};
use std::num::{NonZeroU32, NonZeroU64};

pub(super) struct Time;
impl Clock for Time {
    fn now(&self) -> u64 {
        100
    }
}

pub(super) fn sealed(binding: SourceBinding, tag: u8) -> SealedSources {
    let tracker = SealedEntry::new(SourceKind::Tracker, 1, vec![tag; 20]).expect("sealed");
    SealedSources::new(binding, [tag; 32], vec![tracker]).expect("one tracker")
}

pub(super) fn create(sourced: bool) -> Result<(TempDir, SqliteStore, Scope, SourceBinding)> {
    admit(sourced.then_some(sealed))
}

pub(super) fn admit(
    sources: Option<fn(SourceBinding, u8) -> SealedSources>,
) -> Result<(TempDir, SqliteStore, Scope, SourceBinding)> {
    let dir = crate::fixture::tempdir()?;
    let store = SqliteStore::create(&dir.path().join("edits.db"), Time)?;
    let scope = store.authorize(PrincipalId::new(1).expect("owner"))?;
    let window = store.issue_window(scope, NonZeroU32::new(10).expect("ttl"))?;
    let source = SourceId::new(5).expect("source");
    let create = Create {
        request: RequestId::new(1).expect("first request"),
        download: Download {
            source,
            output: OutputId::new(6).expect("output"),
        },
    };
    let request = Request {
        scope,
        window,
        command: Command::Create(create),
    };
    let target = Target {
        path: "boundary".into(),
        kind: FileKind::Boundary,
    };
    let root = FileIdentity::new(9).expect("root");
    let content = ContentId::V1([5; 20]);
    let admission = if sources.is_some() {
        store.prepare_sourced_files(request.clone(), root, vec![target.clone()], Some(content))
    } else {
        store.prepare_files(request.clone(), root, vec![target.clone()], Some(content))
    };
    let Admission::Create {
        task, execution, ..
    } = admission.expect("reservation")
    else {
        return Err(StoreError::InvalidPlan);
    };
    let owner = SourceBinding {
        profile: scope.profile,
        task,
        source,
    };
    let session = Session {
        instance: InstanceId::new(1).expect("instance"),
        epoch: InstanceEpoch::new(1).expect("epoch"),
    };
    let plan = CommitPlan::create(
        create,
        Assignment {
            task,
            execution,
            session,
        },
    );
    let manifest = Manifest {
        root,
        container: FileIdentity::new(10).expect("container"),
        artifacts: vec![Artifact {
            target,
            key: "boundary".into(),
            identity: FileIdentity::new(11).expect("file"),
        }],
    };
    let input = Some(MetainfoBytes::new(b"original", content).expect("admitted"));
    if let Some(batch) = sources {
        store
            .commit_sourced_files(request, plan, manifest, batch(owner, 1), input)
            .expect("admit sources");
    } else {
        store
            .commit_files(request, plan, manifest, input)
            .expect("admit plain");
    }
    Ok((dir, store, scope, owner))
}

pub(super) fn prepare(
    db: &Connection,
    scope: Scope,
    task: TaskId,
    batch: Option<&SealedSources>,
) -> Result<Receipt> {
    let number: u64 = db.query_row(
        "UPDATE event_cursor SET high_water=high_water+1 WHERE singleton=1 RETURNING high_water",
        [],
        |row| row.get(0),
    )?;
    db.execute(
        "UPDATE tasks SET control_version=?1,revision=?1,updated_seq=?1,
             other_commands=other_commands+1 WHERE task_id=?2",
        [number, task.get()],
    )?;
    let op: u64 = db.query_row(
        "INSERT INTO operations(task_id,principal_id,kind)
         VALUES (?1,?2,'configure_task') RETURNING operation_id",
        [task.get(), scope.principal.get()],
        |row| row.get(0),
    )?;
    let mut command = vec![9];
    command.extend(task.get().to_be_bytes());
    command.extend((number - 1).to_be_bytes());
    let serial = db.query_row(
        "INSERT INTO receipts(profile_id,principal_id,request_id,window_id,store_epoch,expires_at,
            canonical_version,fingerprint,operation_id,task_id,control_version,revision,seq)
         SELECT profile_id,principal_id,?1,window_id,store_epoch,expires_at,1,?2,?3,task_id,?1,?1,?1
         FROM receipts WHERE request_id=1 RETURNING window_id",
        params![number, command, op],
        |row| row.get(0),
    )?;
    let receipt = Receipt {
        request: RequestId::new(number).expect("request"),
        window: WindowId {
            history: scope.history(),
            serial,
        },
        epoch: scope.epoch,
        operation: OperationId::new(op).expect("operation"),
        task,
        control_version: ControlVersion::new(number).expect("control"),
        revision: Revision::new(number).expect("revision"),
        sequence: NonZeroU64::new(number).expect("sequence"),
    };
    projection::settings::save(
        db,
        scope.principal,
        receipt,
        TaskSetting::Trackers(TrackerBatch::of(batch)),
    )?;
    Ok(receipt)
}

pub(super) fn edit(
    store: &SqliteStore,
    scope: Scope,
    task: TaskId,
    batch: Option<SealedSources>,
) -> Result<Receipt> {
    store
        .writer
        .transact(move |db| record(db, scope, task, batch.as_ref()))
}

pub(super) fn record(
    db: &Connection,
    scope: Scope,
    task: TaskId,
    batch: Option<&SealedSources>,
) -> Result<Receipt> {
    let receipt = prepare(db, scope, task, batch)?;
    sources::edit_trackers(db, scope, receipt, batch)?;
    let current = projection::task(db, task)?.ok_or(StoreError::Corrupt)?;
    let projection = ito_ports::watch::Projection::from_task(&current, receipt.sequence);
    let digest = crate::watch::setting_digest(&projection)?;
    db.execute(
        "INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,setting_digest)
         VALUES (?1,?2,?1,?1,'configure_task','run','ready',0,?3)",
        params![receipt.sequence.get(), task.get(), digest],
    )?;
    Ok(receipt)
}
