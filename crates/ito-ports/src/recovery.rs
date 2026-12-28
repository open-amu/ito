//! Host authority for profile surveys, bounded restart work and claim release.

mod store;

pub use store::RecoveryStore;

use alloc::vec::Vec;
use ito_domain::{Binding, Execution, OutputId, Session};

use crate::{control::ControlDriver, delivery::CreateDriver, store::History};

/// Recovery must inspect creates and control every verified lifetime on
/// the same authenticated backend. A survey covers the whole profile separately.
pub trait RecoveryDriver: CreateDriver + ControlDriver {}
impl<D: CreateDriver + ControlDriver + ?Sized> RecoveryDriver for D {}

/// Independent evidence about dynamically granted payloads. This covers
/// selected handles and pending transfers, including work lost by a restore.
/// It does not require dropping the original container or auxiliary group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PayloadCustody {
    /// The payload barrier is closed, prior jobs have drained and no selected
    /// handles remain. Drivers with no selection capability also report this.
    Detached,
    /// A grant is still effective. An inherited writer cannot be verified yet.
    Retained,
}

/// A writer discovered independently of the restored database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveWriter {
    /// Verified internal binding lifetime and original delivery.
    pub binding: Binding,
    /// Output the writer can still modify.
    pub output: OutputId,
    /// Verified for this lifetime during this survey, including paused writers.
    /// If the adapter cannot tell, the survey must be inconclusive.
    pub paused: bool,
    /// Observe even if the backup predates the first selection. Pausing alone
    /// cannot establish that an earlier payload grant was relinquished.
    pub payloads: PayloadCustody,
}

/// Complete, quiescent inventory including work started after the backup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileInventory {
    /// Storage history in which this survey was requested.
    pub history: History,
    /// Cover original sessions even when no writer remains. A retired
    /// execution with a committed handoff and no active binding needs no
    /// separate empty entry. Still include every observed live writer.
    pub sessions: Vec<Session>,
    /// Every live writer in the managed profile, including unknown tasks.
    pub writers: Vec<LiveWriter>,
}

/// Independent host authority covering all sessions and managed outputs.
/// The old host must be fenced and previous calls settled before returning
/// Some. A list derived solely from the restored database is insufficient.
/// Observe custody after fencing. Do not change priorities or detach files
/// from inside this read-only survey.
pub trait RecoverySurvey {
    /// Return None whenever completeness or exclusive ownership is in doubt.
    fn survey(&self, history: History) -> Option<ProfileInventory>;

    /// Attest that the process owning this exact session has exited, no
    /// helper or sender can survive it and the session will not be reused.
    /// Supply an independent, fenced inventory covering that session too.
    /// An empty registry, PID lookup or absent file lock cannot prove exit.
    /// Return None without an independent process lifetime guarantee.
    fn after_exit(&self, _history: History, _session: Session) -> Option<ProfileInventory> {
        None
    }

    /// Attest this execution only. A process-lifetime lock can cover a
    /// strict subset of a profile's executions, even on the same instance.
    /// Hosts independently fencing an entire session retain their stronger
    /// guarantee. This cannot substitute for the profile survey on restore.
    fn after_execution_exit(
        &self,
        history: History,
        execution: Execution,
    ) -> Option<ProfileInventory> {
        self.after_exit(history, execution.session)
    }
}
