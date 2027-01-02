//! Authenticate the original choice using only permanent admission facts.
//! Neither a later grant nor removal can replace the first receipt.

use super::layout;
use crate::{Result, StoreError, columns};
use ito_domain::{ControlVersion, Start, TaskId};
use ito_ports::{
    acceptance::{PrincipalId, Receipt},
    files::InitialSelection,
    sharing::SharingIntent,
};
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};

pub(crate) fn start(db: &Connection, task: TaskId, operation: u64) -> Result<Start> {
    let paused = db
        .prepare_cached("SELECT paused FROM host_tasks WHERE task_id=?1 AND operation_id=?2")?
        .query_row([task.get(), operation], |row| row.get(0))
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    Ok(if columns::flag(paused)? {
        Start::Paused
    } else {
        Start::Run
    })
}

fn header(
    identity: [u64; 9],
    key: [u8; 16],
    paused: bool,
    all_files: bool,
    sharing: SharingIntent,
    layout: &[u8],
) -> Sha256 {
    let mut hash = Sha256::new();
    hash.update(b"ito/host-task/1");
    for number in identity {
        hash.update(number.to_be_bytes());
    }
    hash.update(key);
    hash.update([u8::from(paused), u8::from(all_files)]);
    hash.update(sharing.bytes());
    hash.update(Sha256::digest(layout));
    hash
}

pub(crate) fn host_digest(
    receipt: Receipt,
    principal: PrincipalId,
    initial: &InitialSelection,
) -> [u8; 32] {
    let choice = initial.input.choice();
    let mut hash = header(
        [
            receipt.window.history.profile.get(),
            receipt.epoch.get(),
            receipt.window.serial.get(),
            receipt.request.get(),
            receipt.task.get(),
            receipt.operation.get(),
            receipt.sequence.get(),
            principal.get(),
            choice.manifest_id().get(),
        ],
        initial.host_task_id.to_bytes(),
        initial.start == Start::Paused,
        initial.all_files,
        initial.sharing,
        &layout::encode(choice.manifest()),
    );
    for file in choice.files() {
        hash.update(file.get().to_be_bytes());
    }
    hash.finalize().into()
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    for query in [
        "SELECT 1 FROM host_tasks h
         LEFT JOIN operations o USING(operation_id,task_id,principal_id)
         LEFT JOIN receipts r USING(operation_id,task_id,principal_id)
         LEFT JOIN task_titles n USING(task_id) LEFT JOIN task_metainfo m USING(task_id)
         LEFT JOIN selections s USING(operation_id) LEFT JOIN executions x USING(execution_id,task_id)
         LEFT JOIN content_layouts l USING(execution_id,manifest_id)
         LEFT JOIN store_meta d ON d.singleton=1
         LEFT JOIN event_cursor w ON w.singleton=1 LEFT JOIN events e ON e.seq=r.seq
         WHERE o.kind IS NOT 'create' OR x.generation IS NOT 1 OR n.task_id IS NULL
           OR r.profile_id IS NOT d.profile_id OR r.store_epoch>d.store_epoch OR l.execution_id IS NULL
           OR m.origin IS NOT 'admitted' OR s.selection_version IS NOT 1
           OR r.revision IS NOT 1 OR r.control_version IS NOT 1 OR r.seq>w.high_water
           OR (h.all_files=1 AND n.file_count!=s.member_count)
           OR (r.seq>w.retained_after AND (e.task_id IS NOT h.task_id OR e.kind IS NOT 'create'
                OR e.creation IS NOT 'ready' OR e.control_version IS NOT 1 OR e.revision IS NOT 1
                OR e.desired IS NOT CASE WHEN h.paused=1 THEN 'paused' ELSE 'run' END
                OR e.selection_version IS NOT 1 OR e.latest_selection_version IS NOT 1
                OR e.manifest_id IS NOT s.manifest_id OR e.selection_status IS NOT 'pending'
                OR e.frozen!=0 OR e.paused!=0 OR e.released!=0 OR e.completion IS NOT NULL))",
        // An initially paused selection may have many replacements before
        // the first dispatch. A higher control version alone proves no resume.
        "SELECT 1 FROM host_tasks h JOIN selections s USING(operation_id)
         JOIN attempts a USING(execution_id)
         WHERE a.ordinal=1 AND a.dispatch_revision IS NOT NULL AND coalesce((
             SELECT o.kind='resume' AND r.revision<a.dispatch_revision
             FROM operations o JOIN receipts r USING(operation_id,task_id,principal_id)
             WHERE o.task_id=h.task_id AND o.kind IN ('pause','resume')
               AND r.control_version<=a.dispatch_control_version
             ORDER BY o.operation_id DESC LIMIT 1), h.paused=0) IS NOT (a.check_intent IS NOT 'paused')",
        "SELECT 1 FROM tasks t LEFT JOIN host_tasks h USING(task_id)
         WHERE h.task_id IS NULL AND ((t.control_version=1 AND t.desired='paused')
           OR t.completion_version=t.control_version)",
        "SELECT 1 FROM events e LEFT JOIN host_tasks h USING(task_id)
         WHERE (e.latest_selection_version=e.control_version OR (e.kind='create'
                   AND (e.desired='paused' OR e.latest_selection_version IS NOT NULL)))
           AND h.task_id IS NULL",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    validate_digests(db)
}

// Stream one layout and verify membership against its slot count. Released paths, payload
// bytes, metainfo and credential envelopes are never needed here.
fn validate_digests(db: &Connection) -> Result<()> {
    let mut groups = db.prepare(
        "SELECT h.*,r.profile_id,r.store_epoch,r.window_id,r.request_id,r.seq,
                s.execution_id,s.member_count,s.manifest_id,l.layout
         FROM host_tasks h JOIN receipts r USING(operation_id,task_id,principal_id)
         JOIN selections s USING(operation_id)
         JOIN content_layouts l USING(execution_id,manifest_id)",
    )?;
    let mut rows = groups.query([])?;
    while let Some(row) = rows.next()? {
        let raw = columns::bytes(row, "layout")?;
        let slots = layout::slot_count(raw.len())?;
        let mut hash = header(
            [
                row.get("profile_id")?,
                row.get("store_epoch")?,
                row.get("window_id")?,
                row.get("request_id")?,
                row.get("task_id")?,
                row.get("operation_id")?,
                row.get("seq")?,
                row.get("principal_id")?,
                row.get("manifest_id")?,
            ],
            columns::fixed(row, "host_task_id")?,
            columns::flag(row.get("paused")?)?,
            columns::flag(row.get("all_files")?)?,
            crate::checkpoint::sharing::intent(
                db,
                TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?,
                ControlVersion::INITIAL,
            )?
            .unwrap_or_default(),
            raw,
        );
        let mut remaining = row.get::<_, usize>("member_count")?;
        if !(1..=slots).contains(&remaining) {
            return Err(StoreError::Corrupt);
        }
        crate::member_pages::scan(
            db,
            "SELECT file_id FROM selection_members WHERE execution_id=?1 AND selection_version=1
             AND file_id>?2 ORDER BY file_id LIMIT ?3",
            &[row.get("execution_id")?],
            |file| {
                remaining = remaining.checked_sub(1).ok_or(StoreError::Corrupt)?;
                let id = columns::fixed::<8>(file, "file_id")?;
                hash.update(id);
                Ok(id)
            },
        )?;
        if remaining != 0 || <[u8; 32]>::from(hash.finalize()) != columns::fixed(row, "digest")? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
