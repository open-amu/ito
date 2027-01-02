//! One owner turn checks the binding, installed mapping and backend together.
//! Sampling the picker never grants a read lease or enables uploads.

mod capture;
mod restart;
use capture::Mode;

use super::{Binding, DriverError, Libtorrent, Live, ManagedWrite, Selection, failure};
use crate::backend::Owner;

use ito_ports::{
    checkpoint::{
        Capture, CheckpointDriver, DriverFormat, RecheckCursor, RecheckPage, RecheckScan,
        RecheckStop, SessionRegistration,
    },
    store::{History, StoreFailure},
};
pub(super) use restart::Restart;
#[cfg(test)]
pub(super) use restart::Submission;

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
            if owner.shutdown.fenced() {
                return Err(DriverError::Closed);
            }
            let live = owner.lifetime.access(binding)?;
            if !live.pump()?.checked {
                return Ok(false);
            }
            Ok(live.native.restart_ready(index)?)
        })?
    }
}

impl<W: ManagedWrite> SessionRegistration for Libtorrent<W> {
    fn registered_for(
        &self,
        history: History,
        download: ito_domain::Download,
        manifest: Option<ito_domain::ManifestId>,
    ) -> bool {
        matches!(
            self.call(move |owner| {
                !owner.shutdown.fenced()
                    && owner.history == history
                    && owner.lifetime.registered_for(download, manifest)
            }),
            Ok(true)
        )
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
        let mode = if flush { Mode::Paused } else { Mode::Observe };
        self.sample(history, binding, selection, mode)
    }

    fn capture_running(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<Capture, StoreFailure> {
        self.sample(history, binding, selection, Mode::Running)
    }

    fn restart_cursor(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<RecheckCursor, StoreFailure> {
        let choice = selection.clone();
        self.call(move |owner| {
            owner.shutdown.check_capture(false)?;
            owner
                .checkpoint(history, binding, &choice)?
                .restart_cursor()
        })
        .map_err(failure)?
    }

    fn recheck(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        scan: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        let scan = scan.clone();
        let choice = selection.clone();
        self.call(move |owner| {
            owner.shutdown.check_capture(false)?;
            owner
                .checkpoint(history, binding, &choice)?
                .scan(&choice, &scan)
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
