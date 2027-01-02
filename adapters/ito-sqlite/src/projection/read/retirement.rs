//! An unsent generation starts at retirement. Once dispatched, its
//! durable attempt already includes commands accepted before that grant.

use super::{decode, valid};
use crate::{Result, StoreError};
use ito_domain::{
    ControlVersion, CreateAttempt, Desired, Download, Execution, Generation, ManifestId, Revision,
    Task,
};
use rusqlite::Connection;

#[derive(Clone, Copy)]
pub(super) struct Edge {
    revision: Revision,
    control_version: ControlVersion,
    intent: Desired,
    manifest: Option<ManifestId>,
    returned: Option<ManifestId>,
}

pub(super) fn load(db: &Connection, owner: Execution) -> Result<Option<Edge>> {
    // Earlier versions rebuild only restart edges during upgrade preflight.
    if owner.generation == Generation::FIRST || !db.table_exists(Some("main"), "retirements")? {
        return Ok(None);
    }
    let mut query = db.prepare_cached(
        "SELECT revision,control_version,intent,manifest_id,
           (SELECT h.manifest_id FROM execution_handoffs h JOIN selections s USING(execution_id)
             WHERE h.execution_id=?1 AND r.manifest_id IS NULL
               AND s.selection_version=1 AND s.operation_id IS NULL)
         FROM retirements r WHERE execution_id=?1",
    )?;
    let mut rows = query.query([owner.id.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let intent = match row.get::<_, String>(2)?.as_str() {
        "run" => Desired::Run,
        "paused" => Desired::Paused,
        _ => return Err(StoreError::Corrupt),
    };
    Ok(Some(Edge {
        revision: decode(row.get(0)?, Revision::new)?,
        control_version: decode(row.get(1)?, ControlVersion::new)?,
        intent,
        manifest: row
            .get::<_, Option<i64>>(3)?
            .map(|value| decode(value, ManifestId::new))
            .transpose()?,
        returned: row
            .get::<_, Option<i64>>(4)?
            .map(|value| decode(value, ManifestId::new))
            .transpose()?,
    }))
}

impl Edge {
    pub(super) fn control_version(self) -> ControlVersion {
        self.control_version
    }

    pub(super) fn ready(
        self,
        db: &Connection,
        download: Download,
        owner: Execution,
    ) -> Result<Task> {
        // After dispatch the attempt already includes this observation.
        // Earlier schemas can rebuild retirements during migration preflight.
        let invalidated = db.table_exists(Some("main"), "completion_invalidations")?
            && db
                .prepare_cached("SELECT 1 FROM completion_invalidations WHERE execution_id=?1")?
                .exists([owner.id.get()])?;
        let revision = self
            .revision
            .get()
            .checked_add(u64::from(invalidated))
            .and_then(Revision::new)
            .ok_or(StoreError::Corrupt)?;
        valid(Task::rebuild_retirement(
            download,
            owner,
            revision,
            self.intent,
            self.manifest,
        ))
    }

    pub(super) fn dispatched(
        self,
        download: Download,
        attempt: CreateAttempt,
        revision: Revision,
    ) -> Result<Task> {
        let before = revision
            .get()
            .checked_sub(1)
            .and_then(Revision::new)
            .filter(|value| value.get() >= self.revision.get())
            .ok_or(StoreError::Corrupt)?;
        // An ordinary dispatch of a retired task is only legal under Run.
        let task = valid(Task::rebuild_retirement(
            download,
            attempt.execution,
            before,
            Desired::Run,
            self.manifest,
        ))?;
        match self.returned {
            Some(manifest) => valid(task.dispatch_returned(attempt, manifest)),
            None => valid(task.dispatch(attempt)),
        }
    }
}
