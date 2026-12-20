//! One profile budget spans admission, execution and response handoff.
//! No scheduler lock survives a call to storage or an external driver.

mod ledger;
mod limits;
mod permit;

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, atomic::AtomicBool},
    time::Duration,
};

use ito_domain::{CreateAttempt, Download, InstanceId};
use ito_ports::{
    acceptance::{Command, Receipt, Request},
    control::{Action, ActionKind, Child, Report, StopPageRequest},
    delivery::CreateEvidence,
    store::StoreFailure,
};

use crate::ServiceError;
pub use crate::service::{Queued, Reply};
use ledger::{Lane, Ledger};
pub use limits::{Capacity, Limits};
pub(crate) use permit::Permit;

const REQUEST_BYTES: usize = size_of::<Request>() + size_of::<Result<Receipt, ServiceError>>();
const CONTROL_HEADER: usize =
    size_of::<Action>() + size_of::<StopPageRequest>() + size_of::<Report>();
const CONTROL_BYTES: usize = CONTROL_HEADER + size_of::<Child>();
const MAX_CONTROL_BYTES: usize = 8 * 1024;

// Limits admit at least one child in both lanes. One complete
// action and its reply share the same reservation.
const fn child_capacity(bytes: usize) -> usize {
    (bytes - CONTROL_HEADER) / size_of::<Child>()
}

/// Shared by every endpoint and worker for one open profile. Acquisition
/// never waits for capacity. Dropping a queued request, finishing a response
/// or unwinding a call returns its permit. Shutdown seals every clone.
#[derive(Clone, Default)]
pub struct Scheduler(Arc<Shared>);

#[derive(Default)]
struct Shared {
    limits: Limits,
    ledger: Mutex<Ledger>,
    drained: Condvar,
    file_drain: AtomicBool,
}

impl Scheduler {
    /// Open a fresh profile budget. Clone this handle for different sessions.
    pub fn new(limits: Limits) -> Self {
        Self(Arc::new(Shared {
            limits,
            ..Shared::default()
        }))
    }

    fn ledger(&self) -> Result<MutexGuard<'_, Ledger>, StoreFailure> {
        self.0.ledger.lock().map_err(|_| StoreFailure::Closed)
    }

    /// Outstanding requests and responses across all lanes.
    pub fn usage(&self) -> Result<Capacity, StoreFailure> {
        Ok(self.ledger()?.used())
    }

    fn acquire(
        &self,
        lane: Lane,
        bytes: usize,
        instance: Option<InstanceId>,
    ) -> Result<Permit, StoreFailure> {
        Permit::acquire(self, lane, bytes, instance)
    }

    pub(crate) fn ordinary(&self, bytes: usize) -> Result<Permit, StoreFailure> {
        self.acquire(Lane::Ordinary, bytes, None)
    }

    pub(crate) fn urgent(&self, bytes: usize) -> Result<Permit, StoreFailure> {
        self.acquire(Lane::Urgent, bytes, None)
    }

    pub(crate) fn request(
        &self,
        request: &Request,
        extra_bytes: usize,
    ) -> Result<Permit, StoreFailure> {
        let bytes = REQUEST_BYTES
            .checked_add(extra_bytes)
            .ok_or(StoreFailure::OutOfRange)?;
        match request.command {
            Command::Remove(_) => self.urgent(bytes),
            Command::Create(_) | Command::Pause(_) | Command::Resume(_) => self.ordinary(bytes),
        }
    }

    pub(crate) fn dispatch(&self, instance: InstanceId) -> Result<Permit, StoreFailure> {
        let bytes =
            size_of::<CreateAttempt>() + size_of::<Download>() + size_of::<CreateEvidence>();
        self.acquire(Lane::Ordinary, bytes, Some(instance))
    }

    pub(crate) fn inventory(&self, instance: InstanceId) -> Result<Permit, StoreFailure> {
        let bytes = size_of::<CreateAttempt>() + size_of::<CreateEvidence>();
        self.acquire(Lane::Urgent, bytes, Some(instance))
    }

    pub(crate) fn control(
        &self,
        instance: InstanceId,
        kind: ActionKind,
    ) -> Result<Permit, StoreFailure> {
        let lane = match kind {
            ActionKind::Pause | ActionKind::Resume => Lane::Ordinary,
            ActionKind::Stop => Lane::Urgent,
        };
        self.acquire(lane, self.0.limits.control_bytes(), Some(instance))
    }

    /// Number of child lifetimes that fit in one page, regardless of the
    /// total membership sealed by the stop.
    /// Both lanes must fit the reply. A single action uses at most 8 KiB.
    /// Spare vector capacity is discarded before handoff to storage.
    pub fn stop_child_limit(&self) -> usize {
        child_capacity(self.0.limits.control_bytes())
    }

    pub(crate) fn inspection(&self, instance: InstanceId) -> Result<Permit, StoreFailure> {
        self.acquire(Lane::Urgent, self.0.limits.control_bytes(), Some(instance))
    }

    pub(crate) fn notification(&self) -> Result<Permit, StoreFailure> {
        self.urgent(self.0.limits.control_bytes())
    }

    pub(crate) fn seal(&self) -> Result<(), StoreFailure> {
        self.ledger()?.sealed = true;
        Ok(())
    }

    pub(crate) fn drain(&self, remaining: Duration) -> Result<bool, StoreFailure> {
        let (ledger, _) = self
            .0
            .drained
            .wait_timeout_while(self.ledger()?, remaining, |ledger| {
                ledger.used().messages != 0
            })
            .map_err(|_| StoreFailure::Closed)?;
        Ok(ledger.used().messages == 0)
    }
}
