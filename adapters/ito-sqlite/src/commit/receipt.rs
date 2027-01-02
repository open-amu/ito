//! Versioned equality and replay of the original acceptance record.

use std::num::NonZeroU64;

use ito_domain::{ControlVersion, RequestId, Revision, Task, TaskId};
use ito_ports::acceptance::{
    Command, ConfigureTask, OperationId, Receipt, Request, Scope, TaskSetting, WindowId,
};
use rusqlite::{Connection, params};

use crate::{Result, StoreError};

const CANONICAL_VERSION: i64 = 1;

// This covers the command header only. Managed files and selections also
// compare their immutable inputs before returning any replay.
fn canonical(command: Command, deleting: bool) -> [u8; 17] {
    let (tag, first, second) = match command {
        Command::Create(c) => (1, c.download.source.get(), c.download.output.get()),
        Command::Remove(c) => (if deleting { 8 } else { 2 }, c.task.get(), c.expected.get()),
        Command::ConfigureTask(c) => (
            if matches!(c.setting, TaskSetting::Sharing(_)) {
                7
            } else {
                9
            },
            c.task.get(),
            c.expected.get(),
        ),
        Command::Recheck(c) => (6, c.task.get(), c.expected.get()),
        Command::Pause(c) => (3, c.task.get(), c.expected.get()),
        Command::Resume(c) => (4, c.task.get(), c.expected.get()),
        Command::Select(c) => (5, c.task.get(), c.expected.get()),
    };
    let mut bytes = [tag; 17];
    bytes[1..9].copy_from_slice(&first.to_be_bytes());
    bytes[9..].copy_from_slice(&second.to_be_bytes());
    bytes
}

pub(super) fn lookup(
    db: &Connection,
    scope: Scope,
    request: RequestId,
    replay: Option<(Request, bool)>,
) -> Result<Option<Receipt>> {
    let mut query = db.prepare_cached(
        "SELECT window_id, store_epoch, canonical_version, fingerprint, operation_id,
                task_id, control_version, revision, seq
         FROM receipts WHERE profile_id=?1 AND principal_id=?2 AND request_id=?3",
    )?;
    let mut rows = query.query(params![
        scope.profile.get(),
        scope.principal.get(),
        i64::try_from(request.get())?
    ])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    if row.get::<_, u64>("store_epoch")? != scope.epoch.get() {
        return Err(StoreError::WrongEpoch);
    }
    let window = WindowId {
        history: scope.history(),
        serial: row.get("window_id")?,
    };
    if row.get::<_, i64>("canonical_version")? != CANONICAL_VERSION {
        return Err(StoreError::UnsupportedFormat);
    }
    if let Some((input, deleting)) = replay.clone()
        && (window != input.window
            || row.get::<_, [u8; 17]>("fingerprint")? != canonical(input.command, deleting))
    {
        return Err(StoreError::RequestConflict);
    }
    let receipt = Receipt {
        request,
        window,
        epoch: scope.epoch,
        operation: OperationId::new(row.get("operation_id")?).ok_or(StoreError::Corrupt)?,
        task: TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?,
        control_version: ControlVersion::new(row.get("control_version")?)
            .ok_or(StoreError::Corrupt)?,
        revision: Revision::new(row.get("revision")?).ok_or(StoreError::Corrupt)?,
        sequence: row.get("seq")?,
    };
    if let Some(Command::ConfigureTask(command)) = replay.map(|(request, _)| request.command) {
        let original = match command.setting {
            TaskSetting::Sharing(_) => {
                TaskSetting::Sharing(crate::checkpoint::sharing::original(db, receipt)?)
            }
            TaskSetting::Queue(_)
            | TaskSetting::Files { .. }
            | TaskSetting::Limits(_)
            | TaskSetting::Trackers(_) => crate::projection::settings::original(db, receipt)?,
        };
        if command.setting != original {
            return Err(StoreError::RequestConflict);
        }
    }
    Ok(Some(receipt))
}

pub(super) fn save(
    db: &Connection,
    input: Request,
    next: &Task,
    sequence: i64,
    expires: i64,
    deleting: bool,
) -> Result<Receipt> {
    let scope = input.scope;
    let task = next.execution().task;
    let kind = match input.command {
        Command::Create(_) => "create",
        Command::Remove(_) => "remove",
        Command::ConfigureTask(ConfigureTask {
            setting: TaskSetting::Sharing(_),
            ..
        }) => "configure_sharing",
        Command::ConfigureTask(_) => "configure_task",
        Command::Recheck(_) => "recheck",
        Command::Pause(_) => "pause",
        Command::Resume(_) => "resume",
        Command::Select(_) => "select",
    };
    let operation = db.query_row(
        "INSERT INTO operations(task_id,principal_id,kind) VALUES (?1,?2,?3)
         RETURNING operation_id",
        params![task.get(), scope.principal.get(), kind],
        |row| row.get(0),
    )?;
    let receipt = Receipt {
        request: input.command.id(),
        window: input.window,
        epoch: scope.epoch,
        operation: OperationId::new(operation).ok_or(StoreError::Corrupt)?,
        task,
        control_version: next.control_version(),
        revision: next.revision(),
        sequence: NonZeroU64::new(sequence.try_into()?).ok_or(StoreError::Corrupt)?,
    };
    let inserted = db.execute(
        "INSERT INTO receipts(profile_id, principal_id, request_id, window_id, store_epoch,
         expires_at, canonical_version, fingerprint, operation_id, task_id, control_version,
         revision, seq) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            scope.profile.get(),
            scope.principal.get(),
            receipt.request.get(),
            input.window.serial,
            scope.epoch.get(),
            expires,
            CANONICAL_VERSION,
            canonical(input.command, deleting),
            operation,
            task.get(),
            receipt.control_version.get(),
            receipt.revision.get(),
            sequence
        ],
    )?;
    if inserted != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(receipt)
}

impl crate::SqliteStore {
    /// A profile caller supplies only the desired file IDs. Compare the
    /// exact header and original membership even after handoff or release.
    /// Return None for an unseen command. File admission still repeats the
    /// full authorization and replay checks in the write transaction.
    pub fn selection_receipt(
        &self,
        request: Request,
        members: &[ito_domain::FileId],
    ) -> std::result::Result<Option<Receipt>, ito_ports::store::StoreFailure> {
        if !matches!(request.command, Command::Select(_)) {
            return Err(ito_ports::store::StoreFailure::InvalidPlan);
        }
        self.read(|db| {
            let ito_ports::acceptance::Admission::Replay(receipt) =
                super::admission::prepare(db, self.clock.as_ref(), request)?
            else {
                return Ok(None);
            };
            if members.is_empty() {
                return Err(StoreError::RequestConflict);
            }
            let mut requested = members.iter();
            crate::member_pages::scan(
                db,
                "SELECT m.file_id,s.member_count FROM selections s JOIN selection_members m
                   USING(execution_id,selection_version)
                 WHERE s.operation_id=?1 AND m.file_id>?2 ORDER BY m.file_id LIMIT ?3",
                &[receipt.operation.get()],
                |row| {
                    let id = row.get::<_, [u8; 8]>(0)?;
                    if requested.next().map(|file| file.get().to_be_bytes()) != Some(id)
                        || row.get::<_, usize>(1)? != members.len()
                    {
                        return Err(StoreError::RequestConflict);
                    }
                    Ok(id)
                },
            )?;
            if requested.next().is_some() {
                return Err(StoreError::RequestConflict);
            }
            Ok(Some(receipt))
        })
        .map_err(Into::into)
    }
}
