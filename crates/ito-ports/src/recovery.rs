//! Host authority for profile surveys, bounded restart work and claim release.

mod store;

pub use store::RecoveryStore;

use alloc::vec::Vec;
use ito_domain::{Binding, OutputId, Session};

use crate::{control::ControlDriver, delivery::CreateDriver, store::History};

/// Recovery must inspect creates and control every verified lifetime on
/// the same authenticated backend. A survey covers the whole profile separately.
pub trait RecoveryDriver: CreateDriver + ControlDriver {}
impl<D: CreateDriver + ControlDriver + ?Sized> RecoveryDriver for D {}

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
}

/// Complete, quiescent inventory including work started after the backup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileInventory {
    /// Storage history in which this survey was requested.
    pub history: History,
    /// Original sessions covered, including retired sessions with no writers.
    pub sessions: Vec<Session>,
    /// Every live writer in the managed profile, including unknown tasks.
    pub writers: Vec<LiveWriter>,
}

/// Independent host authority covering all sessions and managed outputs.
/// The old host must be fenced and previous calls settled before returning
/// Some. A list derived solely from the restored database is insufficient.
pub trait RecoverySurvey {
    /// Return None whenever completeness or exclusive ownership is in doubt.
    fn survey(&self, history: History) -> Option<ProfileInventory>;
}
