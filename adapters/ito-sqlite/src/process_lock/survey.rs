//! Freeze eligibility at startup. A Ready task may reuse its old session
//! on a later dispatch, so a range of execution numbers alone is insufficient.

use super::{Owner, ProcessLock, Store};
use crate::StoreError;
use ito_domain::{Execution, Session};
use ito_ports::{
    recovery::{ProfileInventory, RecoverySurvey},
    store::History,
};
use std::collections::{BTreeMap, BTreeSet};

// At most one entry per previously unsettled managed claim. No history
// or Ready queue is retained, and new registrations can only shrink it.
#[derive(Default)]
pub(super) struct Prior {
    sessions: BTreeMap<(u64, u64), Option<Execution>>,
    pending: Option<Pending>,
}

struct Pending {
    holder: ito_process_sys::ProcessIdentity,
    nonce: [u8; 16],
    confirmed: BTreeSet<u64>,
}

fn key(session: Session) -> (u64, u64) {
    (session.instance.get(), session.epoch.get())
}

impl Prior {
    pub(super) fn load(store: &crate::SqliteStore, floor: u64) -> crate::Result<Self> {
        store.read(|db| {
            let mut prior = Self::default();
            // A confirmed stop can leave the claim pending a file drain.
            // Its original create remains applied after the binding retires.
            let mut query = db.prepare(
                "SELECT x.execution_id, x.task_id, x.generation, x.instance_id, x.instance_epoch
                 FROM executions x JOIN claims c USING(execution_id,task_id)
                 JOIN file_manifests f USING(execution_id)
                 JOIN outbox o USING(execution_id)
                 WHERE x.active=1 AND x.execution_id>?1 AND (x.execution_id >> 32)=?2
                   AND o.kind='create' AND (o.state='uncertain' OR
                       (o.result='applied' AND EXISTS (
                           SELECT 1 FROM bindings b WHERE b.execution_id=x.execution_id
                             AND b.attempt=o.last_attempt AND b.active=1)))",
            )?;
            let mut rows = query.query([floor, store.history().epoch.get()])?;
            while let Some(row) = rows.next()? {
                let execution = crate::projection::execution(row)?;
                // A shared session has no independent single-writer coverage.
                prior
                    .sessions
                    .entry(key(execution.session))
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(execution));
            }
            Ok(prior)
        })
    }

    pub(super) fn exclude(&mut self, session: Session) {
        self.sessions.remove(&key(session));
    }

    pub(super) fn pending(
        store: &crate::SqliteStore,
        floor: u64,
        holder: ito_process_sys::ProcessIdentity,
        nonce: [u8; 16],
    ) -> crate::Result<Self> {
        let mut prior = Self::load(store, floor)?;
        prior.pending = Some(Pending {
            holder,
            nonce,
            confirmed: BTreeSet::new(),
        });
        Ok(prior)
    }

    fn contains(&self, execution: Execution) -> bool {
        self.sessions.get(&key(execution.session)) == Some(&Some(execution))
    }

    pub(super) fn question(
        &self,
        execution: Execution,
    ) -> Option<(ito_process_sys::ProcessIdentity, [u8; 16])> {
        let pending = self.pending.as_ref()?;
        (self.contains(execution) && !pending.confirmed.contains(&execution.id.get()))
            .then_some((pending.holder, pending.nonce))
    }

    pub(super) fn confirm(&mut self, execution: Execution, nonce: [u8; 16]) -> bool {
        if !self.contains(execution) {
            return false;
        }
        self.pending.as_mut().is_some_and(|pending| {
            pending.nonce == nonce && pending.confirmed.insert(execution.id.get())
        })
    }

    fn eligible(&self, execution: Execution) -> bool {
        self.contains(execution) && self.question(execution).is_none()
    }
}

impl RecoverySurvey for ProcessLock {
    fn survey(&self, _: History) -> Option<ProfileInventory> {
        // This lock cannot enumerate writers that predate a restored backup.
        None
    }

    fn after_execution_exit(
        &self,
        history: History,
        execution: Execution,
    ) -> Option<ProfileInventory> {
        if !Self::is_supported() || history != self.history {
            return None;
        }
        // Coverage can only shrink. Reject misses before any I/O and
        // check again in case a registration raced the independent open.
        let eligible = |owner: &Owner| {
            if !matches!(owner.store, Store::Open) || !owner.prior.eligible(execution) {
                return Err(StoreError::Unauthorized);
            }
            Ok(())
        };
        let file = self
            .with_owner(|owner| {
                eligible(owner)?;
                Ok(std::sync::Arc::clone(&owner.file))
            })
            .ok()?;
        file.check().ok()?;
        if !file.conflicts().ok()? {
            return None;
        }
        self.with_owner(|owner| {
            eligible(owner)?;
            Ok(ProfileInventory {
                history,
                sessions: vec![execution.session],
                writers: Vec::new(),
            })
        })
        .ok()
    }
}

impl ProcessLock {
    /// Return the independent inventory only during the restoring open.
    /// Check the current pair, record and lock again on every request.
    /// This alone cannot clear a restore barrier or prove an execution exit.
    pub fn restore_inventory(
        &self,
        history: History,
    ) -> crate::Result<Option<std::sync::Arc<crate::RestoreInventory>>> {
        if history != self.history {
            return Err(StoreError::WrongEpoch);
        }
        let file = self.with_owner(|owner| {
            if !matches!(owner.store, Store::Open) {
                return Err(StoreError::Closed);
            }
            Ok(std::sync::Arc::clone(&owner.file))
        })?;
        let Some(inventory) = file.inventory() else {
            return Ok(None);
        };
        file.check()?;
        if !file.conflicts()? {
            return Ok(None);
        }
        self.with_owner(|owner| Ok(matches!(owner.store, Store::Open).then_some(inventory)))
    }
}
