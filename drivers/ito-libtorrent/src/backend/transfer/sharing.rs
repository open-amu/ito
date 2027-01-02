//! Upload rights are local to a particular writer and installed picker.
//! Inspection never opens a gate, even after a lost or superseded reply.

mod clock;

use super::{DriverError, Libtorrent, Live, ManagedWrite, Result, failure};
use crate::backend::Owner;
use ito_lt_sys::SwarmStatus;
use ito_ports::{
    sharing::{SharingAction, SharingDriver, SharingReply},
    store::{History, StoreFailure},
};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Grant {
    latest: Option<SharingAction>,
    clock: clock::ActiveTime,
}

impl<W: ManagedWrite> SharingDriver for Libtorrent<W> {
    fn inhibit_sharing(
        &self,
        history: History,
        binding: super::Binding,
    ) -> std::result::Result<(), StoreFailure> {
        self.call(move |owner| {
            if history != owner.history {
                return Err(StoreFailure::WrongEpoch);
            }
            owner
                .lifetime
                .access(binding)
                .and_then(|live| live.revoke_sharing())
                .map_err(failure)
        })
        .map_err(failure)?
    }

    fn share(&self, action: SharingAction) -> std::result::Result<SharingReply, StoreFailure> {
        self.call(move |owner| owner.sharing(action, Operation::Apply))
            .map_err(failure)?
    }

    fn inspect_sharing(
        &self,
        action: SharingAction,
    ) -> std::result::Result<SharingReply, StoreFailure> {
        self.call(move |owner| owner.sharing(action, Operation::Inspect))
            .map_err(failure)?
    }
}

#[derive(PartialEq, Eq)]
enum Operation {
    Apply,
    Inspect,
}

impl<W: ManagedWrite> Owner<W> {
    fn sharing(
        &mut self,
        action: SharingAction,
        operation: Operation,
    ) -> std::result::Result<SharingReply, StoreFailure> {
        if action.history() != self.history {
            return Err(StoreFailure::WrongEpoch);
        }
        if self.shutdown.fenced() {
            return Err(StoreFailure::Closed);
        }
        let live = self.lifetime.access(action.binding()).map_err(failure)?;
        if live.installed.as_ref().map(|s| s.key()) != Some(action.selection()) {
            return Err(StoreFailure::StalePlan);
        }
        if let Some(prior) = live.sharing.latest {
            if prior == action {
                return live.inspect_upload();
            }
            if prior.serial().get() >= action.serial().get() {
                return Err(StoreFailure::StalePlan);
            }
        }
        // A crash can occur after the authorization commits but before
        // the owner sees the request. Never infer delivery of this action.
        if operation == Operation::Inspect {
            // Inspection consumes this serial even if the host never sent
            // it. No older or delayed grant can cross that observation.
            live.sharing.latest = Some(action);
            return live.inspect_upload();
        }
        if action.enabled() {
            if self.control.blocks_payload() {
                return Err(StoreFailure::Busy);
            }
            let snapshot = live.pump().map_err(failure)?;
            if !live.matches(&snapshot)
                || snapshot.needs_recheck
                || snapshot.paused
                || !snapshot.transferring
            {
                return Err(StoreFailure::StalePlan);
            }
        }
        let active = match live.swarm() {
            Ok(status) => status.upload_enabled,
            Err(DriverError::Invalid) if !action.enabled() => return Ok(SharingReply::Stopped),
            Err(error) => return Err(failure(error)),
        };
        live.sharing.latest = Some(action);
        if active != action.enabled() {
            live.sharing.clock.interrupt();
            live.native
                .set_upload(action.enabled())
                .map_err(|error| failure(error.into()))?;
        }
        live.inspect_upload()
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend) fn swarm(&mut self) -> Result<SwarmStatus> {
        let status = self.native.swarm();
        let eligible = status
            .as_ref()
            .is_ok_and(|s| s.eligible && s.upload_enabled && !s.upload_fault);
        self.sharing.clock.record(Instant::now(), eligible)?;
        // Even after a denied write, call native to fence the upload
        // gate and end the eligible interval. Its generic disk failure
        // must preserve the same cause as the next pump. A one-shot
        // result still belongs to the operation that will collect it.
        if matches!(status, Err(ito_lt_sys::NativeError::Failed)) && self.lost_access() {
            self.report_deferred()?;
        }
        Ok(status?)
    }

    pub(super) fn revoke_sharing(&mut self) -> Result<()> {
        if self.sharing.latest.is_some() {
            // Never count across a transition, even if the native operation
            // fails. A new grant must be ordered after the old one.
            let observed = self.swarm();
            self.sharing.clock.interrupt();
            match observed {
                Err(DriverError::Invalid) => return Ok(()),
                Ok(_) | Err(_) => self.native.set_upload(false)?,
            }
        }
        Ok(())
    }

    fn inspect_upload(&mut self) -> std::result::Result<SharingReply, StoreFailure> {
        match self.swarm() {
            Ok(status) if status.upload_enabled => Ok(SharingReply::Active),
            Ok(status) if status.upload_pending != 0 => Ok(SharingReply::Pending),
            Ok(_) | Err(DriverError::Invalid) => Ok(SharingReply::Stopped),
            Err(error) => Err(failure(error)),
        }
    }

    pub(super) fn sharing_counters(&mut self) -> std::result::Result<(u64, u64), StoreFailure> {
        if self.sharing.latest.is_none() {
            return Ok((0, 0));
        }
        let status = match self.swarm() {
            Err(DriverError::Invalid) => return Ok((0, 0)),
            status => status.map_err(failure)?,
        };
        Ok((status.uploaded_bytes, self.sharing.clock.milliseconds()?))
    }
}
