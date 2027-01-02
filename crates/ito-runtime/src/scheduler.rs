//! One profile budget spans admission, execution and response handoff.
//! No scheduler lock survives a call to storage or an external driver.

mod admission;
mod cadence;
mod control;
mod ledger;
mod limits;
mod metainfo;
pub use metainfo::MetainfoAdmission;
mod permit;
mod playback;
mod shutdown;
mod tracker;
pub use playback::PLAYBACK_BYTES;
pub(crate) use playback::{Registration, Reservation};
pub(crate) use shutdown::ShutdownBudget;
pub(crate) use tracker::Due;
pub use tracker::TrackerTiming;

#[cfg(test)]
mod tests;

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, atomic::AtomicBool},
    time::Duration,
};

use ito_domain::{CreateAttempt, Download, InstanceId};
use ito_ports::{
    acceptance::{Command, Receipt, Request},
    delivery::CreateEvidence,
    store::StoreFailure,
};

use crate::ServiceError;
pub use crate::service::{Queued, Reply};
use control::{CONTROL_BYTES, MAX_CONTROL_BYTES};
use ledger::{Lane, Ledger};
pub use limits::{Capacity, Limits};
pub(crate) use permit::{DrainSlot, ExportSlot, Permit};

const REQUEST_BYTES: usize = size_of::<Request>() + size_of::<Result<Receipt, ServiceError>>();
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
    metainfo: std::sync::atomic::AtomicUsize,
    retiring: AtomicBool,
    media: Mutex<playback::Media>,
    cadence: Mutex<cadence::Cadence>,
    trackers: Mutex<tracker::Schedule>,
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

    /// Outstanding messages and ordinary/urgent bytes. Metainfo has a
    /// separate 100 MiB profile budget and never consumes the urgent reserve.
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
        // The queue and its retries share the same Arc. Account for the
        // operand once, including the canonical prefix on a reset.
        let operand = match &request.command {
            Command::ConfigureTask(edit) => match &edit.setting {
                ito_ports::acceptance::TaskSetting::Files { first, .. } => first.bytes().len(),
                _ => 0,
            },
            _ => 0,
        };
        let bytes = REQUEST_BYTES
            .checked_add(extra_bytes)
            .and_then(|n| n.checked_add(operand))
            .ok_or(StoreFailure::OutOfRange)?;
        match request.command {
            Command::Remove(_) => self.urgent(bytes),
            Command::Create(_)
            | Command::ConfigureTask(_)
            | Command::Pause(_)
            | Command::Recheck(_)
            | Command::Resume(_)
            | Command::Select(_) => self.ordinary(bytes),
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

    fn check_open(&self) -> Result<(), StoreFailure> {
        if self.ledger()?.sealed {
            return Err(StoreFailure::Closed);
        }
        Ok(())
    }

    pub(crate) fn seal(&self) -> Result<(), StoreFailure> {
        self.ledger()?.sealed = true;
        self.0.drained.notify_all();
        Ok(())
    }

    // No permit or admission crosses this wait. The ledger protects both
    // the first check and arming the wake, even if a return won the race.
    pub(crate) fn wait_for_file_drain(&self, delay: Duration) -> Result<(), StoreFailure> {
        self.wait_for_workspace(self.ledger()?, delay)
    }

    fn wait_for_workspace(
        &self,
        ledger: MutexGuard<'_, Ledger>,
        delay: Duration,
    ) -> Result<(), StoreFailure> {
        let (ledger, _) = self
            .0
            .drained
            .wait_timeout_while(ledger, delay, |ledger| ledger.file_drain && !ledger.sealed)
            .map_err(|_| StoreFailure::Closed)?;
        if ledger.sealed {
            return Err(StoreFailure::Closed);
        }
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
