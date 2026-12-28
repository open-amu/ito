//! Resolution is a host capability. Check the adapter's own identity even
//! when the registry says it found the requested session.

use ito_domain::{Creation, InstanceEpoch, InstanceId, Session, Task, TaskId};
use ito_ports::{
    session::{DriverResolver, DriverSession},
    store::{History, StoreFailure},
};

use crate::WorkerError;

pub(crate) enum Sessions {
    Fixed(Session),
    PerTask,
}

impl Sessions {
    pub(crate) fn assign(&self, history: History, task: TaskId) -> Result<Session, StoreFailure> {
        match self {
            Self::Fixed(session) => Ok(*session),
            Self::PerTask => Ok(Session {
                instance: InstanceId::new(task.get()).ok_or(StoreFailure::OutOfRange)?,
                epoch: next_epoch(history, 0)?,
            }),
        }
    }
}

/// Choose the session for a freshly read task without authorizing a call.
/// Pass the highest session epoch registered for this task in this process.
/// Reuse a registration on Busy. Reread the task after an unknown commit.
/// The registry must exclude duplicate live sessions until driver shutdown.
pub fn registration_session(
    history: History,
    task: &Task,
    highest: Option<InstanceEpoch>,
) -> Result<Session, StoreFailure> {
    let stored = task.execution().session;
    match task.creation() {
        Creation::Ready => Ok(stored),
        Creation::Dispatching(_)
        | Creation::Uncertain(_)
        | Creation::Bound(..)
        | Creation::Rejected(..)
        | Creation::Superseded
        | Creation::Quarantined { .. } => {
            let previous = stored
                .epoch
                .get()
                .max(highest.map_or(0, InstanceEpoch::get));
            Ok(Session {
                instance: stored.instance,
                epoch: next_epoch(history, previous)?,
            })
        }
    }
}

fn next_epoch(history: History, previous: u64) -> Result<InstanceEpoch, StoreFailure> {
    // A restore must outrun sessions from the previous storage history.
    // SQLite cannot round-trip an unsigned value beyond its signed range.
    history
        .epoch
        .get()
        .checked_mul(1_u64 << 32)
        .and_then(|floor| floor.max(previous).checked_add(1))
        .filter(|&next| i64::try_from(next).is_ok())
        .and_then(InstanceEpoch::new)
        .ok_or(StoreFailure::OutOfRange)
}

pub(crate) fn resolve<R: DriverResolver + ?Sized>(
    drivers: &R,
    session: Session,
) -> Result<&R::Driver, WorkerError> {
    drivers
        .resolve(session)
        .filter(|driver| driver.session() == session)
        .ok_or(WorkerError::DriverNotBuilt(session))
}
