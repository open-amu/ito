//! Only a plan checked against its entry point reaches the projection writer.
//! Snapshot, claim and dispatch eligibility are rechecked under the writer lock.

use ito_ports::store::{CommitPlan, WriteAuthority};
use rusqlite::Connection;

use super::event;
use crate::{Result, StoreError, projection, recovery};

/// The projection layer can inspect the plan. Only commit entry points
/// may construct this value after checking the required authority.
pub(crate) struct CheckedWrite<'a>(&'a CommitPlan);

impl<'a> CheckedWrite<'a> {
    pub(super) fn new(plan: &'a CommitPlan, authority: WriteAuthority) -> Result<Self> {
        if !plan.write().authorized_by(authority) {
            return Err(StoreError::InvalidPlan);
        }
        Ok(Self(plan))
    }

    pub(crate) fn plan(&self) -> &CommitPlan {
        self.0
    }

    /// Acceptance also saves a receipt at this sequence before appending the event.
    pub(super) fn apply(&self, db: &Connection) -> Result<i64> {
        let plan = self.0;
        let task = plan.next();
        let current = projection::task(db, task.execution().task)?;
        let claim = projection::claim(db, task.download().output)?;
        if !plan.matches(current.as_ref(), claim) {
            return Err(StoreError::StalePlan);
        }
        if projection::Change::for_write(plan.write()) == projection::Change::Dispatch
            && !recovery::can_dispatch(db)?
        {
            return Err(StoreError::RecoveryRequired);
        }
        // With no effective selection the caller may neither invent a
        // returned group nor discard one by issuing an ordinary create.
        if matches!(plan.write(), ito_ports::store::Write::Dispatch(_))
            && let Some(previous) = current.as_ref()
            && previous.latest_selection().is_none()
            && task.latest_selection().map(|key| key.manifest_id)
                != crate::selection::displaced(db, previous)?
        {
            return Err(StoreError::InvalidPlan);
        }
        if let ito_ports::store::Write::ConfigureSharing(_, policy) = plan.write() {
            let previous = current.as_ref().ok_or(StoreError::InvalidPlan)?;
            let (profile, epoch) = crate::authority::identity(db)?;
            let history = ito_ports::store::History { profile, epoch };
            if *policy
                == crate::checkpoint::sharing::policy(
                    db,
                    history,
                    previous.execution().task,
                    previous.control_version(),
                )?
            {
                return Err(StoreError::InvalidPlan);
            }
        }
        let seq = event::reserve(db)?;
        projection::apply(db, self, seq)?;
        Ok(seq)
    }

    pub(super) fn record(self, db: &Connection) -> Result<()> {
        let seq = self.apply(db)?;
        event::append(db, self.0, seq)
    }
}
