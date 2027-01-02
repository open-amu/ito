//! All admitted lifetimes are consecutive within one binding. Once closed,
//! this immutable count reproduces every page without retaining descriptors.

use super::super::{DriverError, Result, audit::AuditRetry};
use super::{ActionState, Control, Queued};
use ito_domain::BindingId;
use ito_ports::control::{Child, Outcome, StopPageRequest};
use ito_ports::files::ManagedPayload;
use std::{num::NonZeroU64, time::Instant};

/// One stop can inherit at most one uninstalled group from a selection.
/// Join the writer even on cancellation failure. Seal only after both
/// groups are closed. A disconnected owner consumes the candidate once.
pub(in crate::backend) enum Stop<P> {
    Joining(Result<Option<P>>),
    Auditing {
        pins: P,
        total: usize,
        retry: AuditRetry,
    },
}

impl<P: ManagedPayload> Stop<P> {
    fn into_pins(self) -> Result<Option<P>> {
        match self {
            Self::Joining(result) => result,
            Self::Auditing { pins, .. } => Ok(Some(pins)),
        }
    }

    pub(super) fn cancel(self) -> Result<()> {
        self.into_pins()?
            .map_or(Ok(()), ManagedPayload::close)
            .map_err(DriverError::Storage)
    }

    pub(super) fn poll(
        &mut self,
        now: Instant,
        join: impl FnOnce() -> Result<usize>,
    ) -> Result<usize> {
        let (total, retry) = match self {
            Self::Joining(_) => (join(), AuditRetry::first(now)),
            Self::Auditing { total, retry, .. } => {
                (Ok(*total), retry.next(now).ok_or(DriverError::Pending)?)
            }
        };
        if total == Err(DriverError::Pending) {
            return total;
        }
        let previous = std::mem::replace(self, Self::Joining(Ok(None)));
        let Ok(total) = total else {
            return previous.cancel().and(total);
        };
        if let Some(pins) = previous.into_pins()?
            && let Some(pins) = pins.try_close_uninstalled().map_err(DriverError::Storage)?
        {
            *self = Self::Auditing { pins, total, retry };
            return Err(DriverError::Pending);
        }
        Ok(total)
    }
}

pub(super) fn page(total: usize, request: StopPageRequest) -> Outcome {
    let offset = request.offset;
    if offset >= total || request.limit == 0 {
        return Outcome::Unknown;
    }
    // Bound one receipt, never the number of lifetimes it can report.
    let count = request.limit.min(256).min(total - offset);
    let Some(end) = offset.checked_add(count) else {
        return Outcome::Unknown;
    };
    let mut children = Vec::with_capacity(end - offset);
    for rank in offset..end {
        let Ok(id) = u64::try_from(rank + 1) else {
            return Outcome::Unknown;
        };
        let (Some(native), Some(lifetime)) = (NonZeroU64::new(id), BindingId::new(id)) else {
            return Outcome::Unknown;
        };
        children.push(Child {
            lifetime,
            native,
            stopped: true,
            closed: true,
            detached: true,
        });
    }
    Outcome::Stopping {
        total,
        offset,
        children,
    }
}

impl<P: ManagedPayload> Control<P> {
    // Disconnection grants no stop. Report any latched failure even
    // when the installed group has no unused candidate to cancel.
    pub(super) fn cancel(mut self) -> Result<()> {
        let outcome = self.settled().map(drop);
        self.stop().cancel().and(outcome)
    }

    pub(super) fn stop(&mut self) -> Stop<P> {
        let pins = match std::mem::replace(self, Self::Idle) {
            Self::Waiting(Queued::Selection(_, change)) => Ok(change.into_pins()),
            Self::Waiting(command @ (Queued::Motion(_) | Queued::Stop(..))) => {
                command.cancel().map(|()| None)
            }
            Self::Sent(_, ActionState::Failed(error)) => Err(error),
            Self::Idle
            | Self::Sent(
                _,
                ActionState::Inspect
                | ActionState::InterruptedSelection(_)
                | ActionState::Applied
                | ActionState::NotApplied
                | ActionState::PauseRequired
                | ActionState::Sealed(_),
            ) => Ok(None),
        };
        Stop::Joining(pins)
    }
}

#[cfg(test)]
mod tests;
