//! Authenticate the policy and its issuing coordinates even when the
//! corresponding bitmap has already rotated out of checkpoint retention.

use crate::{Result, StoreError, columns};
use ito_domain::{Binding, CheckpointSerial, SharingPolicy, Task};
use ito_ports::sharing::SharingIntent;
use ito_ports::{checkpoint::Checkpoint, sharing::SharingStatus, store::History};
use rusqlite::{Connection, Row, params};
use sha2::{Digest, Sha256};

pub(super) struct Setting {
    task_id: u64,
    issued_epoch: u64,
    execution_id: u64,
    binding_id: u64,
    manifest_id: u64,
    selection_version: u64,
    control_version: u64,
    serial: u64,
    policy: [u8; 35],
    enabled: Option<bool>,
    needs_recheck: bool,
}

impl Setting {
    pub(super) fn issue(
        history: History,
        task: &Task,
        snapshot: &Checkpoint,
        policy: &SharingPolicy,
        enabled: Option<bool>,
    ) -> Self {
        Self {
            task_id: task.execution().task.get(),
            issued_epoch: history.epoch.get(),
            execution_id: task.execution().id.get(),
            binding_id: snapshot.binding().id.get(),
            manifest_id: snapshot.selection().manifest_id().get(),
            selection_version: snapshot.selection().selection_version().get(),
            control_version: task.control_version().get(),
            serial: snapshot.serial().get(),
            policy: SharingIntent::new(policy).bytes(),
            enabled,
            needs_recheck: snapshot.needs_recheck(),
        }
    }

    fn digest(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"ito/sharing/1");
        for field in [
            self.task_id,
            self.issued_epoch,
            self.execution_id,
            self.binding_id,
            self.manifest_id,
            self.selection_version,
            self.control_version,
            self.serial,
        ] {
            digest.update(field.to_be_bytes());
        }
        digest.update(self.policy);
        digest.update([
            self.enabled.map_or(2, u8::from),
            u8::from(self.needs_recheck),
        ]);
        digest.finalize().into()
    }

    pub(super) fn insert(&self, db: &Connection) -> Result<()> {
        db.execute(
            "INSERT OR REPLACE INTO sharing_settings(
               task_id,issued_epoch,execution_id,binding_id,manifest_id,selection_version,
               control_version,serial,policy,enabled,needs_recheck,digest)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                self.task_id,
                self.issued_epoch,
                self.execution_id,
                self.binding_id,
                self.manifest_id,
                self.selection_version,
                self.control_version,
                self.serial,
                self.policy,
                self.enabled,
                self.needs_recheck,
                self.digest()
            ],
        )?;
        Ok(())
    }

    pub(super) fn read(row: &Row<'_>) -> Result<(Self, SharingPolicy)> {
        let setting = Self {
            task_id: row.get("task_id")?,
            issued_epoch: row.get("issued_epoch")?,
            execution_id: row.get("execution_id")?,
            binding_id: row.get("binding_id")?,
            manifest_id: row.get("manifest_id")?,
            selection_version: row.get("selection_version")?,
            control_version: row.get("control_version")?,
            serial: row.get("serial")?,
            policy: columns::fixed(row, "policy")?,
            enabled: row
                .get::<_, Option<i64>>("enabled")?
                .map(columns::flag)
                .transpose()?,
            needs_recheck: columns::flag(row.get("needs_recheck")?)?,
        };
        let digest: [u8; 32] = columns::fixed(row, "digest")?;
        if setting.digest() != digest {
            return Err(StoreError::Corrupt);
        }
        let decoded = SharingIntent::from_bytes(setting.policy)
            .map_err(|_| StoreError::Corrupt)?
            .policy();
        Ok((setting, decoded))
    }

    pub(super) fn project(
        &self,
        policy: SharingPolicy,
        history: History,
        task: &Task,
        binding: Binding,
    ) -> Result<SharingStatus> {
        if self.issued_epoch != history.epoch.get() {
            return Ok(SharingStatus::default());
        }
        let key = task.confirmed_selection().ok_or(StoreError::StalePlan)?;
        if let Some(enabled) = self.enabled
            && self.execution_id == task.execution().id.get()
            && self.binding_id == binding.id.get()
            && self.manifest_id == key.manifest_id.get()
            && self.selection_version == key.selection_version.get()
            && self.control_version == task.control_version().get()
        {
            let serial = CheckpointSerial::new(self.serial).ok_or(StoreError::Corrupt)?;
            return SharingStatus::rebuild(
                policy,
                history,
                task,
                binding,
                serial,
                enabled,
                self.needs_recheck,
            )
            .map_err(|_| StoreError::Corrupt);
        }
        Ok(SharingStatus {
            policy,
            latest: None,
            reached: None,
        })
    }
}

#[cfg(test)]
mod tests;
