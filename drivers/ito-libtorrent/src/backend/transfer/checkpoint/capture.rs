//! A checkpoint samples the picker on the descriptor owner. The network can
//! enqueue disk work during a running flush, but only this owner can write.

use super::{
    Binding, Capture, History, Libtorrent, Live, ManagedWrite, PIECE_FORMAT, Selection,
    StoreFailure, failure,
};
use ito_lt_sys::TorrentLayout;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Observe,
    Paused,
    Running,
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
            let result = owner.checkpoint(history, binding, &choice)?.capture(mode)?;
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
    pub(super) fn inspect_selection(
        &mut self,
        paused: bool,
    ) -> Result<TorrentLayout, StoreFailure> {
        let snapshot = self.pump().map_err(failure)?;
        if !snapshot.checked {
            return Err(StoreFailure::Busy);
        }
        if !self.matches(&snapshot) || (paused && !snapshot.paused) {
            return Err(StoreFailure::StalePlan);
        }
        Ok(snapshot)
    }

    fn capture(&mut self, mode: Mode) -> Result<Capture, StoreFailure> {
        // Always service a bounded page first. A busy transfer can keep the
        // native queue occupied indefinitely, so never drain it in a loop.
        let before = self.inspect_selection(mode == Mode::Paused)?;
        if mode == Mode::Running && before.paused {
            return Err(StoreFailure::StalePlan);
        }
        if mode != Mode::Running && !before.idle {
            return Err(StoreFailure::Busy);
        }
        if mode != Mode::Observe {
            self.disk.flush()?;
        }
        let verified = self
            .native
            .capture()
            .map_err(|error| failure(error.into()))?;
        // Observe without servicing more writes across the flush fence.
        let after = self.observe().map_err(failure)?;
        if !self.matches(&after)
            || (mode != Mode::Running && !after.idle)
            || before.paused != after.paused
            || before.loss_epoch != after.loss_epoch
            || before.needs_recheck != after.needs_recheck
        {
            return Err(StoreFailure::Busy);
        }
        Ok(Capture {
            format: PIECE_FORMAT.clone(),
            verified,
            downloaded_bytes: after.payload_bytes,
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: after.needs_recheck,
        })
    }
}
