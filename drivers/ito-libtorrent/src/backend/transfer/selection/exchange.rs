//! Audit before resetting a paused picker or assigning priorities.
//! Only a proven refusal before either mutation preserves the old choice.

use super::*;
use ito_lt_sys::NativeError;
use ito_ports::files::PayloadExchange;

impl<P: ManagedPayload> Change<P> {
    pub(super) fn prepare<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
        retry: AuditRetry,
    ) -> Result<Step> {
        let (pins, reset) = match self.take() {
            Phase::Proposed(pins) => (pins, false),
            Phase::Saving(pins, _) => (pins, true),
            Phase::Preparing { pins, reset, .. } => (pins, reset),
            Phase::Resetting(_)
            | Phase::Assigning
            | Phase::Refusing { .. }
            | Phase::Installing { .. }
            | Phase::Verifying(_)
            | Phase::Consumed => return Err(DriverError::Native),
        };
        let direct = match live
            .disk
            .prepare_exchange(&self.selection, pins, reset)
            .map_err(DriverError::Storage)?
        {
            PayloadExchange::Pending(pins) => {
                self.phase = Phase::Preparing { pins, reset, retry };
                return Ok(Step::Wait);
            }
            PayloadExchange::Refused => None,
            PayloadExchange::Direct(pins) => Some(pins),
            PayloadExchange::Ready(install) => {
                let total = live
                    .lifetimes
                    .checked_add(self.selection.files().len())
                    .ok_or(DriverError::Invalid)?;
                if reset {
                    live.native.reset()?;
                    live.tickets = TicketPolicy::Pause;
                } else {
                    let flags = self
                        .selection
                        .priorities(&live.layout)
                        .map_err(|_| DriverError::Invalid)?;
                    match live.native.select(&flags) {
                        Err(NativeError::Invalid | NativeError::Busy) => return Ok(Step::Refused),
                        Err(error) => return Err(error.into()),
                        Ok(()) => {}
                    }
                }
                install();
                live.lifetimes = total;
                if live.installed.take().is_some() {
                    live.restart.retire();
                }
                live.progress.notify();
                if reset {
                    self.phase = Phase::Assigning;
                    return Ok(Step::Continue);
                }
                live.installed = Some(self.selection.clone());
                return Ok(Step::Inspect);
            }
        };
        let Some(pins) = direct else {
            if reset {
                live.disk
                    .cancel_reselection(&self.selection)
                    .map_err(DriverError::Storage)?;
            }
            return Ok(Step::Refused);
        };
        if reset {
            self.phase = Phase::Resetting(pins);
            live.native.reset()?;
            live.tickets = TicketPolicy::Pause;
            return Ok(Step::Continue);
        }
        self.phase = Phase::Proposed(pins);
        self.assign(live, false)
    }

    pub(super) fn assign_prepared<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
    ) -> Result<Step> {
        live.tickets = TicketPolicy::Ordinary;
        live.native.select(
            &self
                .selection
                .priorities(&live.layout)
                .map_err(|_| DriverError::Invalid)?,
        )?;
        live.progress.notify();
        live.installed = Some(self.selection.clone());
        self.phase = Phase::Verifying(Default::default());
        Ok(Step::Wait)
    }
}
