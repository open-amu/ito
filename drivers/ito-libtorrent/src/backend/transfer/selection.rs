//! A granted change owns its pins until refusal or handoff. Once old
//! coverage is withdrawn, no subsequent error can imply non-application.

mod exchange;
mod install;
mod refusal;
#[cfg(test)]
mod tests;
mod verification;

use super::{DriverError, Live, Result, Selection, TicketPolicy};
use crate::backend::audit::AuditRetry;
use ito_ports::files::{MAX_TARGETS, ManagedPayload, ManagedWrite};
use ito_ports::store::StoreFailure;
use refusal::Refusal;
use std::time::Instant;
use verification::ReadCursor;

pub(in crate::backend) enum Step {
    Continue,
    Wait,
    Refused,
    PauseRequired,
    InterruptedSelection(StoreFailure),
    Inspect,
}

pub(in crate::backend) struct Change<P> {
    selection: Selection,
    phase: Phase<P>,
}

enum Phase<P> {
    Proposed(P),
    Saving(P, ReadCursor<u32>),
    Preparing {
        pins: P,
        reset: bool,
        retry: AuditRetry,
    },
    Resetting(P),
    Assigning,
    Refusing {
        pins: P,
        reason: Refusal,
        retry: AuditRetry,
    },
    Installing {
        pins: P,
        reset: bool,
        retry: AuditRetry,
    },
    Verifying(ReadCursor<Option<u32>>),
    Consumed,
}

impl<P: ManagedPayload> Change<P> {
    pub(in crate::backend) fn new(selection: Selection, pins: P) -> Self {
        Self {
            selection,
            phase: Phase::Proposed(pins),
        }
    }

    pub(in crate::backend) fn into_pins(self) -> Option<P> {
        match self.phase {
            Phase::Proposed(pins)
            | Phase::Saving(pins, _)
            | Phase::Preparing { pins, .. }
            | Phase::Refusing { pins, .. }
            | Phase::Resetting(pins)
            | Phase::Installing { pins, .. } => Some(pins),
            Phase::Assigning | Phase::Verifying(_) | Phase::Consumed => None,
        }
    }

    fn advance_picker<W: ManagedWrite<Payload = P>>(&mut self, live: &mut Live<W>) -> Result<Step> {
        // A successful priority change can only resume file installation.
        // No later turn can send that picker command again.
        if let Phase::Installing { retry, .. } = &self.phase {
            let Some(next) = retry.next(Instant::now()) else {
                return Ok(Step::Wait);
            };
            let Phase::Installing { pins, reset, .. } = self.take() else {
                return Err(DriverError::Native);
            };
            return self.install(live, pins, reset, next);
        }
        live.revoke_sharing()?;
        live.cancel_reads()?;
        let (snapshot, progress) = match live.service_page() {
            Err(DriverError::Pending | DriverError::Storage(StoreFailure::OutputFull))
                if !live.lost_access()
                    && matches!(
                        self.phase,
                        Phase::Resetting(_) | Phase::Assigning | Phase::Verifying(_)
                    ) =>
            {
                return Ok(Step::Wait);
            }
            Err(DriverError::Storage(_))
                if live.lost_access() && matches!(self.phase, Phase::Proposed(_)) =>
            {
                return Ok(Step::Refused);
            }
            // The writer owns the entire new group. A failed data ticket
            // proves no selection result. A separate stop must still sync
            // and close the installed pins, including any pending audit.
            Err(DriverError::Storage(cause))
                if matches!(self.phase, Phase::Verifying(_)) && live.interrupted_data_ticket() =>
            {
                return Ok(Step::InterruptedSelection(cause));
            }
            result => result?,
        };
        if snapshot.checked && snapshot.transferring && matches!(self.phase, Phase::Proposed(_)) {
            return Ok(Step::PauseRequired);
        }
        if !snapshot.checked || !snapshot.idle {
            return Ok(if progress { Step::Continue } else { Step::Wait });
        }
        match &mut self.phase {
            Phase::Proposed(pins) => {
                if !live.accepts(&self.selection, pins) {
                    return Ok(Step::Refused);
                }
                if live.disk.has_data() && !snapshot.paused {
                    return Ok(Step::PauseRequired);
                }
                if snapshot.paused && live.installed.is_some() {
                    live.disk
                        .begin_reselection(&self.selection)
                        .map_err(DriverError::Storage)?;
                    let Phase::Proposed(pins) = self.take() else {
                        return Err(DriverError::Native);
                    };
                    self.phase = Phase::Saving(pins, ReadCursor::default());
                } else {
                    return self.prepare(live, AuditRetry::first(Instant::now()));
                }
            }
            Phase::Saving(_, cursor) => {
                if !snapshot.paused {
                    return Err(DriverError::Native);
                }
                if let Some(step) = live.save(cursor, &self.selection)? {
                    return Ok(step);
                }
                return self.prepare(live, AuditRetry::first(Instant::now()));
            }
            Phase::Preparing { retry, .. } => {
                let Some(next) = retry.next(Instant::now()) else {
                    return Ok(Step::Wait);
                };
                return self.prepare(live, next);
            }
            Phase::Assigning if snapshot.paused => {
                return self.assign_prepared(live);
            }
            Phase::Resetting(_) if snapshot.paused => {
                live.tickets = TicketPolicy::Ordinary;
                return self.assign(live, true);
            }
            Phase::Verifying(previous) if snapshot.paused => {
                if !live.selected(self.selection.key(), &snapshot) {
                    return Err(DriverError::Native);
                }
                return live.recheck(previous, &snapshot);
            }
            Phase::Resetting(_)
            | Phase::Assigning
            | Phase::Refusing { .. }
            | Phase::Installing { .. }
            | Phase::Verifying(_)
            | Phase::Consumed => {
                return Err(DriverError::Native);
            }
        }
        Ok(Step::Continue)
    }

    fn take(&mut self) -> Phase<P> {
        std::mem::replace(&mut self.phase, Phase::Consumed)
    }
}

impl<W: ManagedWrite> Live<W> {
    fn accepts(&self, selection: &Selection, pins: &W::Payload) -> bool {
        selection.files().len() <= MAX_TARGETS
            && self
                .lifetimes
                .checked_add(selection.files().len())
                .is_some()
            && selection.priorities(&self.layout).is_ok()
            && pins.matches(selection.files())
            && self.installed.as_ref().is_none_or(|prior| {
                prior.selection_version().get() < selection.selection_version().get()
            })
    }
}
