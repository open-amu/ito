//! Host-only persistence for delivery facts. There is no driver invocation here.

use ito_domain::CreateAttempt;
use ito_ports::{service::History, store::CommitPlan};

use crate::{InventoryTicket, Result, SqliteStore, authority, commit, projection};

impl SqliteStore {
    /// Persist a dispatch or verified observation against its exact snapshot.
    /// Command plans must use the scoped acceptance port instead.
    pub fn commit_transition(&self, history: History, plan: CommitPlan) -> Result<()> {
        self.writer.transact(move |db| {
            authority::check_history(db, history)?;
            commit::transition(db, &plan)
        })
    }

    /// Reserve a pending inventory for this attempt. No work is returned
    /// for stale identities, a suspended lookup or an outstanding claim.
    pub fn lease_inventory(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<InventoryTicket>> {
        self.writer.transact(move |db| {
            authority::check_history(db, history)?;
            projection::lease_inventory(db, attempt)
        })
    }

    /// Record a completed lookup with no progress and stop automatic retries.
    /// A stale ticket cannot suppress a newer observation.
    pub fn suspend_inventory(&self, ticket: InventoryTicket) -> Result<()> {
        self.writer
            .transact(move |db| projection::suspend_inventory(db, ticket))
    }

    /// Explicitly request another inventory of a suspended attempt.
    pub fn resume_inventory(&self, history: History, attempt: CreateAttempt) -> Result<()> {
        self.writer.transact(move |db| {
            authority::check_history(db, history)?;
            projection::resume_inventory(db, attempt)
        })
    }
}
