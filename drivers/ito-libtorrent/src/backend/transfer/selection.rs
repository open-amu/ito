//! A granted change owns its pins until refusal or handoff. Once old
//! coverage is withdrawn, no subsequent error can imply non-application.

use super::{DriverError, Live, Result, Selection};
use ito_lt_sys::{NativeError, TorrentLayout};
use ito_ports::files::{MAX_TARGETS, ManagedPayload, ManagedWrite};

pub(in crate::backend) enum Step {
    Continue,
    Wait,
    Refused,
    PauseRequired,
    Inspect,
}

pub(in crate::backend) struct Change<P> {
    selection: Selection,
    phase: Phase<P>,
}

enum Phase<P> {
    Proposed(P),
    Saving(P, u32),
    Resetting(P),
    Verifying(Option<u32>),
    Consumed,
}

impl<P: ManagedPayload> Change<P> {
    pub(in crate::backend) fn new(selection: Selection, pins: P) -> Self {
        Self {
            selection,
            phase: Phase::Proposed(pins),
        }
    }

    pub(in crate::backend) fn cancel(self) -> Result<()> {
        match self.phase {
            Phase::Proposed(pins) | Phase::Saving(pins, _) | Phase::Resetting(pins) => {
                pins.close().map_err(DriverError::Storage)
            }
            Phase::Verifying(_) | Phase::Consumed => Ok(()),
        }
    }

    /// One observation, at most one retained piece and one native
    /// mutation per tick. A lookup can never originate one of these steps.
    pub(in crate::backend) fn advance<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
    ) -> Result<Step> {
        let (snapshot, progress) = live.service_page()?;
        if !snapshot.checked {
            return Ok(if progress { Step::Continue } else { Step::Wait });
        }
        if snapshot.transferring && matches!(self.phase, Phase::Proposed(_)) {
            return Ok(Step::PauseRequired);
        }
        if !snapshot.idle {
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
                    self.phase = Phase::Saving(pins, 0);
                } else {
                    return self.assign(live, false);
                }
            }
            Phase::Saving(_, from) => {
                if !snapshot.paused {
                    return Err(DriverError::Native);
                }
                if let Some(index) = live.disk.next_candidate(*from) {
                    if live.native.have(index)?
                        && live.disk.stage_verified(index, &self.selection).is_err()
                    {
                        live.disk
                            .cancel_reselection(&self.selection)
                            .map_err(DriverError::Storage)?;
                        return Ok(Step::Refused);
                    }
                    *from = index.checked_add(1).ok_or(DriverError::Invalid)?;
                } else {
                    live.native.reset()?;
                    let Phase::Saving(pins, _) = self.take() else {
                        return Err(DriverError::Native);
                    };
                    self.phase = Phase::Resetting(pins);
                }
            }
            Phase::Resetting(_) if snapshot.paused => return self.assign(live, true),
            Phase::Verifying(previous) if snapshot.paused => {
                if !live.selected(self.selection.key(), &snapshot) {
                    return Err(DriverError::Native);
                }
                return live.recheck(previous, &snapshot);
            }
            Phase::Resetting(_) | Phase::Verifying(_) | Phase::Consumed => {
                return Err(DriverError::Native);
            }
        }
        Ok(Step::Continue)
    }

    fn take(&mut self) -> Phase<P> {
        std::mem::replace(&mut self.phase, Phase::Consumed)
    }

    fn assign<W: ManagedWrite<Payload = P>>(
        &mut self,
        live: &mut Live<W>,
        reset: bool,
    ) -> Result<Step> {
        let selection = &self.selection;
        let flags = selection
            .priorities(&live.layout)
            .map_err(|_| DriverError::Invalid)?;
        let total = live
            .lifetimes
            .checked_add(selection.files().len())
            .ok_or(DriverError::Invalid)?;
        match live.native.select(&flags) {
            Err(NativeError::Invalid | NativeError::Busy) if !reset => return Ok(Step::Refused),
            Err(error) => return Err(error.into()),
            Ok(()) => {}
        }
        live.installed = None;
        let selection = self.selection.clone();
        let step = match self.take() {
            Phase::Proposed(pins) => {
                live.disk
                    .install(&selection, pins)
                    .map_err(DriverError::Storage)?;
                Step::Inspect
            }
            Phase::Resetting(pins) => {
                live.disk
                    .reinstall(&selection, pins)
                    .map_err(DriverError::Storage)?;
                self.phase = Phase::Verifying(None);
                Step::Wait
            }
            Phase::Saving(..) | Phase::Verifying(_) | Phase::Consumed => {
                return Err(DriverError::Native);
            }
        };
        live.lifetimes = total;
        live.installed = Some(selection);
        Ok(step)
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

    fn recheck(&mut self, previous: &mut Option<u32>, snapshot: &TorrentLayout) -> Result<Step> {
        if let Some(index) = previous.take() {
            let accepted = self.native.have(index)?;
            // A changed physical byte merely loses this candidate. It must
            // be downloaded again. Inconsistent picker evidence is fatal.
            if !matches!(
                (accepted, snapshot.ingest),
                (true, ito_lt_sys::Ingest::Idle) | (false, ito_lt_sys::Ingest::Rejected)
            ) {
                return Err(DriverError::Native);
            }
        }
        let Some(index) = self.disk.next_staged() else {
            return Ok(Step::Inspect);
        };
        let bytes = self.disk.read_staged(index).map_err(DriverError::Storage)?;
        self.native.recheck(index, &bytes)?;
        *previous = Some(index);
        Ok(Step::Continue)
    }
}
