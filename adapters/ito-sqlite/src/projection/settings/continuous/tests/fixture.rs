//! Issue, confirm and publish an ordinary route using the live SQL
//! guards before advancing control independently of the network worker.

use crate::{OpenMode, Result, open, projection::settings};
use ito_domain::{
    ControlVersion, ExecutionId, ManifestId, RequestId, Revision, SelectionKey, SelectionVersion,
    TaskId, TaskLimits,
};
use ito_ports::{
    acceptance::{OperationId, PrincipalId, QueueMove, Receipt, TaskSetting, WindowId},
    sources::TrackerBatch,
    store::{History, ProfileId, StoreEpoch},
};
use rusqlite::{Connection, params};
use std::num::NonZeroU64;

pub(super) const PREPARE: &str =
    "UPDATE network_sessions SET sequence=sequence+1,phase='pending',stage='prepare',
     control_version=(SELECT control_version FROM tasks WHERE task_id=1),
     task_revision=(SELECT revision FROM tasks WHERE task_id=1),
     prepared_sequence=NULL,overlap_mask=session_mask,overlap_connections=session_connections,
     overlap_download=session_download,overlap_upload=session_upload
     WHERE binding_id=7 AND slot='latest'";

pub(super) const CLOSE: &str =
    "UPDATE network_sessions SET sequence=sequence+1,phase='pending',stage='prepare',
     control_version=(SELECT control_version FROM tasks WHERE task_id=1),
     task_revision=(SELECT revision FROM tasks WHERE task_id=1),
     prepared_sequence=NULL,session_mask=0,session_connections=NULL,
     session_download=NULL,session_upload=NULL WHERE slot='latest'";

fn history() -> History {
    History {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("history"),
    }
}

pub(super) fn writer() -> Result<Connection> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    let tx = db.transaction()?;
    let History { profile, epoch } = history();
    open::activate(&tx, OpenMode::Create { profile, epoch }, 0)?;
    tx.execute_batch(include_str!(
        "../../../../control/tests/fixtures/pending_selection.sql"
    ))?;
    tx.execute_batch(
        "INSERT INTO request_windows(window_id,principal_id,store_epoch,issued_at,expires_at)
           VALUES(1,1,1,1,10);
         INSERT INTO receipts VALUES(1,1,1,1,1,10,1,zeroblob(17),1,1,1,1,1),
           (1,1,2,1,1,10,1,zeroblob(17),2,1,2,4,4);
         UPDATE network_policy SET network_version=2,capabilities=1,
            connection_limit=8,requested_connections=8,download_limit=65536,upload_limit=8192;
         INSERT INTO network_sessions(
            binding_id,slot,store_epoch,sequence,phase,task_revision,control_version,
            network_version,capabilities,connection_limit,requested_connections,download_limit,upload_limit,
            metered,low_battery,paused,switching,
            build_mask,driver_mask,probe_mask,source_mask,user_mask,privacy,output_authorized,
            decision,target_mask,explicit_peers,stage,session_mask,overlap_mask)
         SELECT 7,column1,1,1,'pending',4,2,2,1,8,8,65536,8192,0,0,0,0,1,1,1,1,1,'public',1,
            X'000101010101010101010101010101',1,1,'prepare',0,0 FROM (VALUES('origin'),('latest'));
         UPDATE network_sessions SET phase='confirmed' WHERE slot='latest';
         UPDATE network_sessions SET stage='activate',phase='pending',sequence=2,
            prepared_sequence=1,session_mask=1,session_connections=8,
            session_download=65536,session_upload=8192 WHERE slot='latest';
         UPDATE network_sessions SET phase='confirmed' WHERE slot='latest';",
    )?;
    assert_eq!(
        tx.query_row("SELECT published FROM network_frontier", [], |row| row
            .get::<_, u64>(0))?,
        2
    );
    tx.commit()?;
    Ok(db)
}

pub(super) fn command(db: &Connection, kind: &str) -> Result<()> {
    let setting = match kind {
        "queue" => Some(TaskSetting::Queue(QueueMove::Front)),
        "limits" => Some(TaskSetting::Limits(TaskLimits::default())),
        "connections" => Some(TaskSetting::Limits(
            TaskLimits::new(Some(7), None, None).expect("connections"),
        )),
        "maximum" => Some(TaskSetting::Limits(
            TaskLimits::new(Some(200), None, None).expect("maximum"),
        )),
        "download" => Some(TaskSetting::Limits(
            TaskLimits::new(None, Some(65535), None).expect("download"),
        )),
        "upload" => Some(TaskSetting::Limits(
            TaskLimits::new(None, None, Some(8191)).expect("upload"),
        )),
        "files" => Some(TaskSetting::Files {
            execution: ExecutionId::new(4).expect("execution"),
            selection: SelectionKey {
                manifest_id: ManifestId::new(8).expect("manifest"),
                selection_version: SelectionVersion::INITIAL,
            },
            first: {
                let selected = [ito_domain::FileId::new(11).expect("first file")];
                ito_ports::files::FilePreference::new(&selected, &selected).expect("preference")
            },
        }),
        "trackers" => Some(TaskSetting::Trackers(TrackerBatch::of(None))),
        _ => None,
    };
    let kind = if setting.is_some() {
        "configure_task"
    } else {
        kind
    };
    let (version, revision, seq): (u64, u64, u64) = db.query_row(
        "UPDATE tasks SET control_version=control_version+1,revision=revision+1,
         updated_seq=updated_seq+1,other_commands=other_commands+?1
         WHERE task_id=1 RETURNING control_version,revision,updated_seq",
        [setting.is_some()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let op: u64 = db.query_row(
        "INSERT INTO operations(task_id,principal_id,kind) VALUES(1,1,?1) RETURNING operation_id",
        [kind],
        |row| row.get(0),
    )?;
    let mut bytes = vec![9];
    bytes.extend(1u64.to_be_bytes());
    bytes.extend((version - 1).to_be_bytes());
    db.execute(
        "INSERT INTO receipts VALUES(1,1,?1,1,1,10,1,?2,?3,1,?1,?4,?5)",
        params![version, bytes, op, revision, seq],
    )?;
    db.execute_batch("UPDATE event_cursor SET high_water=high_water+1;")?;
    if let Some(setting) = setting {
        let receipt = Receipt {
            request: RequestId::new(version).expect("request"),
            window: WindowId {
                history: history(),
                serial: NonZeroU64::MIN,
            },
            epoch: history().epoch,
            operation: OperationId::new(op).expect("operation"),
            task: TaskId::new(1).expect("task"),
            control_version: ControlVersion::new(version).expect("version"),
            revision: Revision::new(revision).expect("revision"),
            sequence: NonZeroU64::new(seq).expect("seq"),
        };
        settings::save(
            db,
            PrincipalId::new(1).expect("principal"),
            receipt,
            setting,
        )?;
    }
    db.execute_batch("UPDATE event_cursor SET retained_after=high_water;")?;
    Ok(())
}
