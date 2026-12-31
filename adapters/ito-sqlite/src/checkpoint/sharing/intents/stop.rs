//! Bind the first sufficient seal to the original command. A later
//! decrease of the ratio cannot manufacture another grant.

use crate::{Result, SqliteStore, StoreError, columns};
use ito_domain::{Revision, SharingCondition, SharingEnd, SharingPolicy, SharingRule, Task};
use ito_ports::{
    sharing::SharingIntent,
    store::{CommitPlan, Write},
};
use rusqlite::{Connection, Row, params};
use sha2::{Digest, Sha256};

pub(crate) struct SharingRecord {
    pub(crate) intent: SharingIntent,
    stop: Option<(u64, SharingEnd)>,
    digest: [u8; 32],
}

fn tag(reason: SharingEnd) -> &'static str {
    match reason {
        SharingEnd::AllReached => "all",
        SharingEnd::Reached(term) => match term {
            SharingCondition::WantedComplete => "wanted",
            SharingCondition::UploadedBytes(_) => "bytes",
            SharingCondition::Ratio { .. } => "ratio",
            SharingCondition::ActiveMillis(_) => "active",
        },
    }
}

fn reason(intent: SharingIntent, name: &str) -> Result<SharingEnd> {
    let SharingPolicy::DuringDownload(goal) = intent.policy() else {
        return Err(StoreError::Corrupt);
    };
    match goal.rule() {
        SharingRule::All(_) if name == "all" => Ok(SharingEnd::AllReached),
        SharingRule::Any(terms) => terms
            .iter()
            .copied()
            .map(SharingEnd::Reached)
            .find(|end| tag(*end) == name)
            .ok_or(StoreError::Corrupt),
        SharingRule::ManualStop | SharingRule::Continuous | SharingRule::All(_) => {
            Err(StoreError::Corrupt)
        }
    }
}

fn digest(command: [u8; 32], rev: u64, seq: u64, name: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"ito/sharing-stop/1")
        .chain_update(command)
        .chain_update(rev.to_be_bytes())
        .chain_update(seq.to_be_bytes())
        .chain_update(name.as_bytes())
        .finalize()
        .into()
}

impl SharingRecord {
    pub(super) fn read(row: &Row<'_>, intent: SharingIntent, command: [u8; 32]) -> Result<Self> {
        let (stop, expected) = match (
            row.get("stop_revision")?,
            row.get("stop_seq")?,
            row.get::<_, Option<String>>("stop_reason")?,
        ) {
            (None, None, None) => (None, command),
            (Some(rev), Some(seq), Some(name)) => (
                Some((rev, reason(intent, &name)?)),
                digest(command, rev, seq, &name),
            ),
            _ => return Err(StoreError::Corrupt),
        };
        if expected != columns::fixed(row, "digest")? {
            return Err(StoreError::Corrupt);
        }
        Ok(Self {
            intent,
            stop,
            digest: command,
        })
    }

    pub(crate) fn reached(&self, revision: Revision) -> Option<SharingEnd> {
        self.stop
            .filter(|(at, _)| *at <= revision.get())
            .map(|(_, end)| end)
    }
}

impl SqliteStore {
    // Prepare outside the writer. The original intent is immutable for
    // this version. Both entries recheck the entire task before saving.
    pub(in crate::checkpoint) fn sharing_stop(
        &self,
        plan: &CommitPlan,
    ) -> Result<Option<([u8; 32], SharingEnd)>> {
        let (Write::Checkpoint(saved) | Write::Sharing(saved, _)) = plan.write() else {
            return Err(StoreError::InvalidPlan);
        };
        let task = plan.next();
        let Some(record) =
            self.read(|db| super::record(db, task.execution().task, task.control_version()))?
        else {
            return Ok(None);
        };
        if record.stop.is_some() {
            return Ok(None);
        }
        let SharingPolicy::DuringDownload(goal) = record.intent.policy() else {
            return Ok(None);
        };
        Ok(goal
            .reached(saved.stats().totals(), task.completion())
            .map(|end| (record.digest, end)))
    }
}

pub(in crate::checkpoint) fn save(
    db: &Connection,
    task: &Task,
    stop: Option<([u8; 32], SharingEnd)>,
) -> Result<()> {
    let Some((command, end)) = stop else {
        return Ok(());
    };
    let id = task.execution().task.get();
    let seq: u64 = db
        .prepare_cached("SELECT updated_seq FROM tasks WHERE task_id=?1")?
        .query_row([id], |row| row.get(0))?;
    let rev = task.revision().get();
    let name = tag(end);
    if db.execute("UPDATE sharing_intents SET stop_revision=?1,stop_seq=?2,stop_reason=?3,digest=?4
         WHERE task_id=?5 AND control_version=(SELECT max(control_version) FROM sharing_intents WHERE task_id=?5)
          AND digest=?6 AND stop_seq IS NULL",params![rev,seq,name,digest(command,rev,seq,name),id,command])?!=1 {
        return Err(StoreError::Corrupt)
    }
    Ok(())
}
