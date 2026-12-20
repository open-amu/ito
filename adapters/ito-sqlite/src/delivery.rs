//! Host-only persistence for delivery facts. There is no driver invocation here.

mod worker;

use ito_domain::CreateAttempt;
use ito_ports::store::{CommitPlan, History};

use crate::{InventoryTicket, Result, SqliteStore, authority, commit, projection};

impl SqliteStore {
    /// Persist a dispatch or verified observation against its exact snapshot.
    /// Command plans require scoped acceptance. A non-execution proof
    /// requires a ticket through [`ito_ports::delivery::DeliveryStore::persist`].
    pub fn commit_transition(&self, history: History, plan: CommitPlan) -> Result<()> {
        self.writer.transact(move |db| {
            authority::check_history(db, history)?;
            commit::transition(db, &plan, None)
        })
    }

    /// Reserve a due inventory for this attempt. Skip stale identities,
    /// cooling lookups and outstanding claims.
    pub fn lease_inventory(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<InventoryTicket>> {
        let clock = self.clock.clone();
        self.writer.submit(true, move |db| {
            authority::check_history(db, history)?;
            projection::lease_inventory(db, attempt, clock.now())
        })
    }

    /// Suspend after a completed lookup. Only the current uncertain creation
    /// can be checked again automatically when the cooldown expires.
    /// A stale ticket cannot suppress a newer observation.
    pub fn suspend_inventory(&self, ticket: InventoryTicket) -> Result<()> {
        let clock = self.clock.clone();
        self.writer.submit(true, move |db| {
            projection::suspend_inventory(db, ticket, clock.now())
        })
    }

    /// Explicitly wake a suspended or temporarily deferred lookup.
    pub fn resume_inventory(&self, history: History, attempt: CreateAttempt) -> Result<()> {
        self.writer.submit(true, move |db| {
            authority::check_history(db, history)?;
            projection::resume_inventory(db, attempt)
        })
    }
}
