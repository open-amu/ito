//! A checkpoint samples the picker on the descriptor owner. The network can
//! enqueue disk work during a running flush, but only this owner can write.

use super::{
    Binding, Capture, History, Libtorrent, Live, ManagedWrite, PIECE_FORMAT, Selection,
    StoreFailure, failure,
};
use ito_lt_sys::TorrentLayout;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Observe,
    Paused,
    Running,
}

impl Mode {
    // Upload buffers may remain queued for the entire transfer. Only
    // paused or offline observations can require a fully idle picker.
    fn ready(self, snapshot: &TorrentLayout) -> bool {
        match self {
            Self::Paused => snapshot.idle && snapshot.paused,
            Self::Observe => snapshot.idle || (snapshot.transferring && !snapshot.paused),
            Self::Running => !snapshot.paused,
        }
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    pub(super) fn sample(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        mode: Mode,
    ) -> Result<Capture, StoreFailure> {
        let choice = selection.clone();
        self.call(move |owner| {
            let final_flush = owner.shutdown.check_capture(mode == Mode::Paused)?;
            let shutdown = owner.shutdown.clone();
            let result = owner
                .checkpoint(history, binding, &choice)?
                .capture(mode, |error| {
                    if final_flush
                        && matches!(error, StoreFailure::Unauthorized | StoreFailure::OutputFull)
                    {
                        shutdown.audit_failed();
                        return StoreFailure::Unauthorized;
                    }
                    // Losing the root during the audit leaves the same
                    // writer paused. No sample or stop proof exists yet.
                    if final_flush && error == StoreFailure::Unavailable {
                        return StoreFailure::Busy;
                    }
                    error
                })?;
            if final_flush {
                owner.shutdown.flushed();
            } else if owner.shutdown.fenced() {
                return Err(StoreFailure::StalePlan);
            }
            Ok(result)
        })
        .map_err(failure)?
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend::transfer) fn inspect_selection(
        &mut self,
        paused: bool,
    ) -> Result<Rc<TorrentLayout>, StoreFailure> {
        let snapshot = self.pump().map_err(failure)?;
        if !snapshot.checked {
            return Err(StoreFailure::Busy);
        }
        if !self.matches(&snapshot) || (paused && !snapshot.paused) {
            return Err(StoreFailure::StalePlan);
        }
        Ok(snapshot)
    }

    fn capture(
        &mut self,
        mode: Mode,
        flush_error: impl FnOnce(StoreFailure) -> StoreFailure,
    ) -> Result<Capture, StoreFailure> {
        // Always service a bounded page first. A busy transfer can keep the
        // native queue occupied indefinitely, so never drain it in a loop.
        let before = self.inspect_selection(mode == Mode::Paused)?;
        if mode == Mode::Running && before.paused {
            return Err(StoreFailure::StalePlan);
        }
        if !mode.ready(&before) {
            return Err(StoreFailure::Busy);
        }
        // A running seal only covers changes since the preceding seal.
        // A pause or handoff also needs the whole group's current names,
        // including untouched members. Flush first so a missing path can
        // never hide a pending write failure.
        match mode {
            Mode::Observe => Ok(()),
            Mode::Running => self.flush_transfer(),
            Mode::Paused => self.flush_transfer().and_then(|()| self.disk.check_pins()),
        }
        .map_err(flush_error)?;
        // Capture can replace the native readback even on a busy result.
        self.authority = None;
        let verified = self
            .native
            .capture()
            .map_err(|error| failure(error.into()))?;
        // Observe without servicing more writes across the flush fence.
        let after = self.observe().map_err(failure)?;
        if !self.matches(&after)
            || !mode.ready(&after)
            || before.paused != after.paused
            || before.loss_epoch != after.loss_epoch
            || before.needs_recheck != after.needs_recheck
        {
            return Err(StoreFailure::Busy);
        }
        let (uploaded_bytes, active_ms) = self.sharing_counters()?;
        Ok(Capture {
            format: PIECE_FORMAT.clone(),
            verified,
            downloaded_bytes: after.payload_bytes,
            uploaded_bytes,
            active_ms,
            needs_recheck: after.needs_recheck,
        })
    }
}
