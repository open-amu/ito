//! Only the untouched picker can refuse a selection. Keep the unused
//! pins on that same action until cancellation or stop proves closure.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum Refusal {
    NotApplied,
    PauseRequired,
}

impl<P: ManagedPayload> Change<P> {
    pub(in crate::backend) fn advance<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
    ) -> Result<Step> {
        let (reason, retry) = match self.phase {
            Phase::Refusing { reason, retry, .. } => {
                let Some(next) = retry.next(Instant::now()) else {
                    return Ok(Step::Wait);
                };
                (reason, next)
            }
            Phase::Proposed(_)
            | Phase::Saving(..)
            | Phase::Preparing { .. }
            | Phase::Resetting(_)
            | Phase::Assigning
            | Phase::Installing { .. }
            | Phase::Verifying(_)
            | Phase::Consumed => {
                let step = self.advance_picker(live);
                // Between turns the disk watcher can service the same
                // request before this action gets another poll.
                if matches!(self.phase, Phase::Verifying(_)) {
                    match step {
                        Ok(Step::Continue | Step::Wait) => live.tickets.begin_recheck(),
                        Ok(
                            Step::Inspect
                            | Step::Refused
                            | Step::PauseRequired
                            | Step::InterruptedSelection(_),
                        )
                        | Err(_) => live.tickets = TicketPolicy::Ordinary,
                    }
                }
                let reason = match step? {
                    Step::Refused => Refusal::NotApplied,
                    Step::PauseRequired => Refusal::PauseRequired,
                    step @ (Step::Inspect
                    | Step::Continue
                    | Step::Wait
                    | Step::InterruptedSelection(_)) => return Ok(step),
                };
                (reason, AuditRetry::first(Instant::now()))
            }
        };
        match self.take() {
            Phase::Proposed(pins) | Phase::Saving(pins, _) | Phase::Refusing { pins, .. } => {
                if let Some(pins) = pins.try_close_uninstalled().map_err(DriverError::Storage)? {
                    self.phase = Phase::Refusing {
                        pins,
                        reason,
                        retry,
                    };
                    return Ok(Step::Wait);
                }
            }
            Phase::Consumed => {}
            Phase::Preparing { .. }
            | Phase::Resetting(_)
            | Phase::Assigning
            | Phase::Installing { .. }
            | Phase::Verifying(_) => return Err(DriverError::Native),
        }
        Ok(match reason {
            Refusal::NotApplied => Step::Refused,
            Refusal::PauseRequired => Step::PauseRequired,
        })
    }
}
