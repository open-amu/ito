//! The checked write has compared the entire previous task and claim.
//! The projection and receipt now exist in this transaction. Validate
//! the operand against its previous value before exposing the event.

use super::{CommitPlan, Connection, Receipt, Result, StoreError, Write};
use crate::{
    checkpoint::sharing,
    projection::{queue, settings},
};
use ito_ports::acceptance::{Scope, TaskSetting};

pub(super) fn persist(
    db: &Connection,
    scope: Scope,
    receipt: Receipt,
    plan: &CommitPlan,
) -> Result<()> {
    let Write::ConfigureTask(_, setting) = plan.write() else {
        return Err(StoreError::InvalidPlan);
    };
    let previous = plan.expected().ok_or(StoreError::InvalidPlan)?;
    match *setting {
        TaskSetting::Queue(movement) => {
            queue::change(db, scope, receipt.task, movement)?
                .ok_or(StoreError::InvalidPlan)?
                .apply(db)?;
        }
        _ if !settings::changes(db, scope, previous, setting.clone())? => {
            return Err(StoreError::InvalidPlan);
        }
        TaskSetting::Sharing(policy) => {
            return sharing::save_intent(db, scope.principal, receipt, policy);
        }
        TaskSetting::Limits(_) | TaskSetting::Files { .. } | TaskSetting::Trackers(_) => {}
    }
    settings::save(db, scope.principal, receipt, setting.clone())
}
