//! A single native priority change may outlive the root path. Retry only
//! the installation of the original group until a fresh audit succeeds.

use super::{
    AuditRetry, Change, DriverError, Instant, Live, ManagedPayload, ManagedWrite, Phase, Result,
    Step,
};
use ito_lt_sys::NativeError;
use ito_ports::files::PayloadInstallation;

impl<P: ManagedPayload> Change<P> {
    pub(super) fn assign<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
        reset: bool,
    ) -> Result<Step> {
        let flags = self
            .selection
            .priorities(&live.layout)
            .map_err(|_| DriverError::Invalid)?;
        match live.native.select(&flags) {
            Err(NativeError::Invalid | NativeError::Busy) if !reset => return Ok(Step::Refused),
            Err(error) => return Err(error.into()),
            Ok(()) => {}
        }
        live.progress.notify();
        if live.installed.take().is_some() {
            live.restart.retire();
        }
        let pins = match self.take() {
            Phase::Proposed(pins) | Phase::Resetting(pins) => pins,
            Phase::Saving(..)
            | Phase::Preparing { .. }
            | Phase::Refusing { .. }
            | Phase::Assigning
            | Phase::Installing { .. }
            | Phase::Verifying(_)
            | Phase::Consumed => {
                return Err(DriverError::Native);
            }
        };
        self.install(live, pins, reset, AuditRetry::first(Instant::now()))
    }

    pub(super) fn install<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
        pins: P,
        reset: bool,
        retry: AuditRetry,
    ) -> Result<Step> {
        let total = live
            .lifetimes
            .checked_add(self.selection.files().len())
            .ok_or(DriverError::Invalid)?;
        let installation = if reset {
            live.disk.try_reinstall(&self.selection, pins)
        } else {
            live.disk.try_install(&self.selection, pins)
        }
        .map_err(DriverError::Storage)?;
        if let PayloadInstallation::Pending(pins) = installation {
            self.phase = Phase::Installing { pins, reset, retry };
            return Ok(Step::Wait);
        }
        live.lifetimes = total;
        live.installed = Some(self.selection.clone());
        if reset {
            self.phase = Phase::Verifying(Default::default());
            Ok(Step::Wait)
        } else {
            Ok(Step::Inspect)
        }
    }
}
