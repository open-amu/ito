//! The immutable receipt and host group anchor this work even after
//! release erases all source names and a client obtains a new scope.

#[cfg(test)]
mod tests;

use crate::{Result, StoreError, columns, files};
use ito_domain::{ControlVersion, ExecutionId, TaskId};
use ito_ports::{
    acceptance::{Authorization, OperationId, PrincipalId, Receipt, Scope},
    files::{MAX_SLOTS, Manifest},
    store::{ProfileId, StoreEpoch},
};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

pub(super) struct Grant {
    pub(super) scope: Scope,
    pub(super) task: TaskId,
    pub(super) execution: ExecutionId,
    pub(super) operation: OperationId,
    pub(super) payloads: usize,
    version: ControlVersion,
    checksum: [u8; 32],
}

impl Grant {
    pub(super) fn new(
        scope: Scope,
        receipt: Receipt,
        execution: ExecutionId,
        base: &Manifest,
        payloads: usize,
    ) -> Self {
        let mut grant = Self {
            scope,
            task: receipt.task,
            execution,
            operation: receipt.operation,
            payloads,
            version: receipt.control_version,
            checksum: [0; 32],
        };
        grant.checksum = grant.digest(base);
        grant
    }

    fn digest(&self, base: &Manifest) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"ito/deletion-grant/1");
        hash.update(self.scope.profile.get().to_be_bytes());
        hash.update(self.scope.epoch.get().to_be_bytes());
        hash.update(self.scope.principal.get().to_be_bytes());
        hash.update(self.scope.authorization.get().to_be_bytes());
        hash.update(self.task.get().to_be_bytes());
        hash.update(self.execution.get().to_be_bytes());
        hash.update(self.operation.get().to_be_bytes());
        hash.update(self.version.get().to_be_bytes());
        hash.update((self.payloads as u64).to_be_bytes());
        hash.update(base.root.get().to_be_bytes());
        hash.update(base.container.get().to_be_bytes());
        // managed_cleanup has verified the exact kind, spelling and key
        // of the boundary and checkpoint in their original order.
        for artifact in &base.artifacts {
            hash.update(artifact.identity.get().to_be_bytes());
        }
        hash.finalize().into()
    }

    pub(super) fn checksum(&self) -> [u8; 32] {
        self.checksum
    }

    pub(super) fn seal(&self, db: &Connection) -> Result<()> {
        if db.execute(
            "INSERT INTO deletion_grants(task_id,execution_id,store_epoch,operation_id,
                   principal_id,authorization,control_version,payload_count,checksum)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                self.task.get(),
                self.execution.get(),
                self.scope.epoch.get(),
                self.operation.get(),
                self.scope.principal.get(),
                self.scope.authorization.get(),
                self.version.get(),
                self.payloads,
                self.checksum
            ],
        )? != 1
        {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }
}

pub(super) fn managed(db: &Connection, task: TaskId, execution: ExecutionId) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM managed_cleanup WHERE task_id=?1 AND execution_id=?2")?
        .exists([task.get(), execution.get()])?)
}

// Correlate the group check to this grant. An outer join materializes
// every managed manifest each time we advance a single deletion member.
const LOAD: &str = "SELECT g.*, r.profile_id,
                (t.task_id IS NOT NULL AND h.profile_id IS NOT NULL AND EXISTS (
                    SELECT 1 FROM managed_cleanup m WHERE m.task_id=g.task_id
                     AND m.execution_id=g.execution_id AND m.principal_id=g.principal_id
                )) AS anchored,
                (SELECT count(*) FROM deletions d WHERE d.task_id=g.task_id) AS members,
                hex(r.fingerprint)=printf(CASE WHEN g.payload_count=0 THEN '02%016X%016X'
                   ELSE '08%016X%016X' END,g.task_id,g.control_version-1) AS approved
           FROM deletion_grants g
           LEFT JOIN operations o ON o.operation_id=g.operation_id AND o.kind='remove'
             AND o.task_id=g.task_id AND o.principal_id=g.principal_id
           LEFT JOIN receipts r ON r.operation_id=o.operation_id AND r.control_version=g.control_version
             AND r.store_epoch=g.store_epoch AND r.task_id=g.task_id AND r.principal_id=g.principal_id
           LEFT JOIN store_meta h ON h.profile_id=r.profile_id
           LEFT JOIN tasks t ON t.task_id=g.task_id AND t.desired='removed' AND t.control_version=g.control_version
           WHERE g.task_id=?1";

pub(super) fn load(db: &Connection, task: TaskId) -> Result<Option<(Grant, Manifest)>> {
    let mut query = db.prepare_cached(LOAD)?;
    let mut entries = query.query([task.get()])?;
    let Some(row) = entries.next()? else {
        return Ok(None);
    };
    if !row.get::<_, bool>("anchored")? || !row.get::<_, bool>("approved")? {
        return Err(StoreError::Corrupt);
    }
    let scope = Scope {
        profile: ProfileId::new(row.get("profile_id")?).ok_or(StoreError::Corrupt)?,
        epoch: StoreEpoch::new(row.get("store_epoch")?).ok_or(StoreError::Corrupt)?,
        principal: PrincipalId::new(row.get("principal_id")?).ok_or(StoreError::Corrupt)?,
        authorization: Authorization::new(row.get("authorization")?).ok_or(StoreError::Corrupt)?,
    };
    let grant = Grant {
        scope,
        task,
        execution: ExecutionId::new(row.get("execution_id")?).ok_or(StoreError::Corrupt)?,
        operation: OperationId::new(row.get("operation_id")?).ok_or(StoreError::Corrupt)?,
        payloads: row.get("payload_count")?,
        version: ControlVersion::new(row.get("control_version")?).ok_or(StoreError::Corrupt)?,
        checksum: columns::fixed(row, "checksum")?,
    };
    if grant.payloads > MAX_SLOTS || row.get::<_, usize>("members")? != grant.payloads + 2 {
        return Err(StoreError::Corrupt);
    }
    let base = files::load(db, grant.execution)?.ok_or(StoreError::Corrupt)?;
    if base.artifacts.len() != 2 || grant.digest(&base) != grant.checksum {
        return Err(StoreError::Corrupt);
    }
    Ok(Some((grant, base)))
}
