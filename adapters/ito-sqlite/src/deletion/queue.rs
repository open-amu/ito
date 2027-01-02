//! A queue number is permanent. Page strictly by number and keep terminal
//! evidence off the pending index without ever reusing an earlier key.

use super::{grant::Grant, member};
use crate::{Result, StoreError, columns};
use ito_ports::deletion::{DeletionId, DeletionMember, DeletionRecord};
use rusqlite::{Connection, Row, params};

pub(super) fn insert(db: &Connection, grant: &Grant, item: DeletionMember) -> Result<()> {
    let last: u64 = db
        .prepare_cached("SELECT coalesce(max(number),0) FROM deletions")?
        .query_row([], |row| row.get(0))?;
    let number = last
        .checked_add(1)
        .and_then(DeletionId::new)
        .ok_or(StoreError::OutOfRange)?;
    let record = DeletionRecord {
        history: grant.scope.history(),
        task: grant.task,
        execution: grant.execution,
        number,
        revision: 1,
        phase: member::initial(&item),
        member: item,
    };
    let checksum = member::checksum(grant.checksum(), &record);
    let changed = match &record.member {
        DeletionMember::Payload {
            file,
            claim,
            identity,
            parent,
            inode,
            folders,
            leaf,
        } => db
            .prepare_cached(
                "INSERT INTO deletions(number,store_epoch,task_id,execution_id,phase,revision,
                      checksum,file_id,file_token,object_token,parent_token,inode,folders,leaf)
                 VALUES (?1,?2,?3,?4,?13,1,?5,?6,?7,?8,?9,?10,?11,?12)",
            )?
            .execute(params![
                number.get(),
                record.history.epoch.get(),
                record.task.get(),
                record.execution.get(),
                checksum,
                file.get().to_be_bytes(),
                claim.get().to_be_bytes(),
                identity.get().to_be_bytes(),
                parent.get().to_be_bytes(),
                inode.map(|id| id.get().to_be_bytes()),
                folders.as_flattened(),
                leaf,
                member::phase(record.phase),
            ])?,
        DeletionMember::Internal { index } => db
            .prepare_cached(
                "INSERT INTO deletions(number,store_epoch,task_id,execution_id,
                      phase,revision,checksum,ordinal)
                 VALUES (?1,?2,?3,?4,'pending',1,?5,?6)",
            )?
            .execute(params![
                number.get(),
                record.history.epoch.get(),
                record.task.get(),
                record.execution.get(),
                checksum,
                index,
            ])?,
    };
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn decode(grant: &Grant, row: &Row<'_>) -> Result<DeletionRecord> {
    let record = DeletionRecord {
        history: grant.scope.history(),
        task: grant.task,
        execution: grant.execution,
        number: DeletionId::new(row.get("number")?).ok_or(StoreError::Corrupt)?,
        revision: row.get("revision")?,
        member: member::decode(row)?,
        phase: member::state(row)?,
    };
    if row.get::<_, u64>("store_epoch")? != record.history.epoch.get()
        || row.get::<_, u64>("execution_id")? != record.execution.get()
        || record.revision == 0
        || member::checksum(grant.checksum(), &record) != columns::fixed::<32>(row, "checksum")?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(record)
}

pub(super) fn load(db: &Connection, grant: &Grant, number: DeletionId) -> Result<DeletionRecord> {
    let mut query = db.prepare_cached("SELECT * FROM deletions WHERE task_id=?1 AND number=?2")?;
    let mut rows = query.query([grant.task.get(), number.get()])?;
    decode(grant, rows.next()?.ok_or(StoreError::Corrupt)?)
}

pub(super) fn visit(
    db: &Connection,
    grant: &Grant,
    mut accept: impl FnMut(DeletionRecord) -> Result<()>,
) -> Result<()> {
    let mut query =
        db.prepare_cached("SELECT * FROM deletions WHERE task_id=?1 ORDER BY number")?;
    let mut rows = query.query([grant.task.get()])?;
    let mut previous = 0;
    let mut payloads = 0usize;
    let mut internal = 0usize;
    while let Some(row) = rows.next()? {
        let current = decode(grant, row)?;
        match current.member {
            DeletionMember::Payload { file, .. }
                if file.get() > previous && payloads < grant.payloads && internal == 0 =>
            {
                previous = file.get();
                payloads += 1;
            }
            DeletionMember::Internal { index }
                if index == internal && payloads == grant.payloads && internal < 2 =>
            {
                internal += 1;
            }
            _ => return Err(StoreError::Corrupt),
        }
        accept(current)?;
    }
    if internal != 2 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn advance(db: &Connection, grant: &Grant, next: &DeletionRecord) -> Result<()> {
    let changed = db
        .prepare_cached(
            "UPDATE deletions SET phase=?1,revision=?2,checksum=?3 WHERE number=?4 AND task_id=?5",
        )?
        .execute(params![
            member::phase(next.phase),
            next.revision,
            member::checksum(grant.checksum(), next),
            next.number.get(),
            next.task.get()
        ])?;
    if changed != 1 || load(db, grant, next.number)? != *next {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
