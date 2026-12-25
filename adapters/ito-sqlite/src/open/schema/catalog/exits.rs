//! Session exits replace a stop proof or authorize a direct handoff.
//! Neither use can survive without the matching committed transition.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    for query in [
        // The restart chain verifies the exact successor and selection.
        // Its execution may have retired and the original bitmap may be gone.
        "SELECT 1 FROM session_exits e LEFT JOIN session_exit_history h USING(execution_id,binding_id)
         LEFT JOIN restarts r ON r.origin=e.execution_id
         WHERE h.execution_id IS NULL OR h.writing!=0
            OR EXISTS (SELECT 1 FROM claims WHERE execution_id=e.execution_id)
            OR (e.purpose='release' AND (h.executing!=1 OR h.released!=1
                OR EXISTS (SELECT 1 FROM claims WHERE task_id=h.task_id)))
            OR (e.purpose='restart' AND (h.executing!=0 OR r.checkpoint_execution IS NOT e.execution_id))",
        // A stop may not have a child count or even an action yet. Check
        // these writers as well, including when the exit row itself is lost.
        "SELECT 1 FROM bindings b JOIN executions x USING(execution_id)
         LEFT JOIN session_exits e USING(execution_id,binding_id)
         WHERE x.active=1 AND b.active=0 AND e.execution_id IS NULL AND NOT EXISTS (
             SELECT 1 FROM control_actions a WHERE a.binding_id=b.binding_id AND a.state='drained')",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
