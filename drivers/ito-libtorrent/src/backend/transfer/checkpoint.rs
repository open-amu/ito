//! One owner turn checks the binding, installed mapping and backend together.
//! Sampling the picker never grants a read lease or enables uploads.

mod restart;

use super::{Binding, DriverError, Libtorrent, Live, ManagedWrite, Selection, failure};
use crate::backend::Owner;
use ito_lt_sys::TorrentLayout;
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, DriverFormat, Recheck},
    store::{History, StoreFailure},
};
pub(super) use restart::Restart;

// This version describes whole-piece candidates in manifest order, with
// boundary bytes and synthetic padding verified together. Library and ABI
// upgrades keep the identifier while those semantics remain compatible.
static PIECE_FORMAT: DriverFormat =
    DriverFormat::from_static("libtorrent-pieces/1").expect("valid piece format");

impl<W: ManagedWrite> Libtorrent<W> {
    /// Check for the expected digest before pausing a new writer for restart.
    /// A magnet can provide v2 piece layers later than its layout. Pump with
    /// a deadline, then leave missing candidates for a new download. This
    /// query grants no transfer permission or evidence of possession.
    pub fn restart_ready(&self, binding: Binding, index: u32) -> Result<bool, DriverError> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            if !live.pump()?.checked {
                return Ok(false);
            }
            Ok(live.native.restart_ready(index)?)
        })?
    }
}

impl<W: ManagedWrite> CheckpointDriver for Libtorrent<W> {
    fn format(&self) -> &DriverFormat {
        &PIECE_FORMAT
    }

    fn capture(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        flush: bool,
    ) -> Result<Capture, StoreFailure> {
        let choice = selection.clone();
        self.call(move |owner| owner.checkpoint(history, binding, &choice)?.capture(flush))
            .map_err(failure)?
    }

    fn restart_cursor(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<u32, StoreFailure> {
        let choice = selection.clone();
        self.call(move |owner| {
            owner
                .checkpoint(history, binding, &choice)?
                .restart_cursor()
        })
        .map_err(failure)?
    }

    fn restart_piece(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        index: u32,
    ) -> Result<Recheck, StoreFailure> {
        let choice = selection.clone();
        self.call(move |owner| {
            owner
                .checkpoint(history, binding, &choice)?
                .restart_piece(index)
        })
        .map_err(failure)?
    }
}

impl<W: ManagedWrite> Owner<W> {
    fn checkpoint(
        &mut self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<&mut Live<W>, StoreFailure> {
        if self.history != history {
            return Err(StoreFailure::WrongEpoch);
        }
        let live = self.lifetime.access(binding).map_err(failure)?;
        if self.control.blocks_payload() {
            return Err(StoreFailure::Busy);
        }
        // Reusing the correct selection key with different files must not
        // authorize reading those files or attributing progress to them.
        if live.installed.as_ref() != Some(selection) {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(live)
    }
}

impl<W: ManagedWrite> Live<W> {
    fn inspect_selection(&mut self, paused: bool) -> Result<TorrentLayout, StoreFailure> {
        let snapshot = self.pump().map_err(failure)?;
        if !snapshot.checked {
            return Err(StoreFailure::Busy);
        }
        if !self.matches(&snapshot) || (paused && !snapshot.paused) {
            return Err(StoreFailure::StalePlan);
        }
        Ok(snapshot)
    }

    fn capture(&mut self, flush: bool) -> Result<Capture, StoreFailure> {
        let before = self.inspect_selection(flush)?;
        if !before.idle {
            return Err(StoreFailure::Busy);
        }
        if flush {
            self.disk.flush()?;
        }
        let verified = self
            .native
            .capture()
            .map_err(|error| failure(error.into()))?;
        // A read alert, loss or new disk work can invalidate an earlier
        // observation. Retry rather than combining evidence across it.
        let after = self.inspect_selection(flush)?;
        if !after.idle
            || before.loss_epoch != after.loss_epoch
            || before.needs_recheck != after.needs_recheck
        {
            return Err(StoreFailure::Busy);
        }
        Ok(Capture {
            format: PIECE_FORMAT.clone(),
            verified,
            downloaded_bytes: after.payload_bytes,
            needs_recheck: after.needs_recheck,
        })
    }
}
