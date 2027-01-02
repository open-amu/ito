//! A driver read produces a whole logical piece for the trusted host.
//! Both priority readback and a matching installed route must still hold.

mod requests;

use super::{DriverError, Libtorrent, Live, ManagedWrite, TorrentLayout, failure};
use crate::backend::Owner;
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver, PlaybackGrant},
    store::StoreFailure,
};
pub(super) use requests::Requests;
use std::rc::Rc;

impl<W: ManagedWrite> Live<W> {
    pub(super) fn cancel_reads(&mut self) -> super::Result<()> {
        self.reads.cancel_all(&mut self.native)?;
        Ok(())
    }

    fn collect_turn(&mut self) -> super::Result<Option<Rc<TorrentLayout>>> {
        let cached = self.authority.take();
        self.report_deferred()?;
        let (current, _) =
            self.service_tickets(|live| live.native.collect().map_err(DriverError::from))?;
        if current {
            self.authority = cached;
        }
        Ok(self.authority.clone())
    }
}

impl<W: ManagedWrite> Owner<W> {
    // Only this worker can change the route between authorization and
    // collection. It never waits here for a piece or a future alert.
    fn playback(&mut self, request: PieceRequest) -> Result<(&mut Live<W>, usize), StoreFailure> {
        let live = self.lifetime.access(request.binding).map_err(failure)?;
        if self.shutdown.fenced() || self.control.blocks_payload() {
            return Err(StoreFailure::StalePlan);
        }
        // Reconcile any notices in this same owner job before submitting
        // work or delivering bytes against the installed selection.
        let snapshot = match live.collect_turn().map_err(failure)? {
            Some(snapshot) => snapshot,
            None => live.pump().map_err(failure)?,
        };
        if !snapshot.checked {
            return Err(StoreFailure::Unavailable);
        }
        if snapshot.paused {
            if !live.restart.opened(request.file) || !live.scanned(request.index) {
                return Err(StoreFailure::StalePlan);
            }
            let span = live
                .layout
                .file(request.file)
                .map_err(|_| StoreFailure::Unauthorized)?;
            let offset = u64::from(request.index) * span.piece_length();
            if span.length() == 0
                || offset >= span.offset() + span.length()
                || offset.saturating_add(span.piece_length()) <= span.offset()
                || request.range.is_some_and(|cut| {
                    offset.saturating_add(cut.start()) < span.offset()
                        || offset.saturating_add(cut.end()) > span.offset() + span.length()
                })
            {
                return Err(StoreFailure::Unauthorized);
            }
            if !live
                .native
                .have(request.index)
                .map_err(|error| failure(error.into()))?
            {
                return Err(StoreFailure::Busy);
            }
        }
        if !live.selected(request.selection, &snapshot) {
            return Err(StoreFailure::Unauthorized);
        }
        let length = live.disk.selected_piece_length(request.index)?;
        if let Some(range) = request.range {
            if range.end() > length as u64 {
                return Err(StoreFailure::OutOfRange);
            }
            return Ok((live, range.length() as usize));
        }
        Ok((live, length))
    }
}

impl<W: ManagedWrite> PlaybackDriver for Libtorrent<W> {
    fn check_recheck(&self, grant: PlaybackGrant) -> Result<(), StoreFailure> {
        let binding = grant.binding()?;
        self.call(move |owner| {
            if owner.shutdown.fenced() || owner.control.blocks_payload() {
                return Err(StoreFailure::StalePlan);
            }
            let live = owner.lifetime.access(binding).map_err(failure)?;
            let snapshot = live.inspect_selection(true)?;
            let file = grant.file;
            let choice = live.installed.as_ref().ok_or(StoreFailure::Unauthorized)?;
            if !live.selected(grant.selection, &snapshot)
                || live.layout.file(file.file_id()).ok() != Some(file)
                || !choice.files().contains(&file.file_id())
            {
                return Err(StoreFailure::Unauthorized);
            }
            // With no siblings there is no remaining scan to overlap.
            // Keep the ordinary pause fence until this picker resumes.
            if choice.files().len() == 1 {
                return Err(StoreFailure::StalePlan);
            }
            let width = file.piece_length();
            let pieces = if file.length() == 0 {
                0..0
            } else {
                file.offset() / width..(file.offset() + file.length()).div_ceil(width)
            };
            if snapshot.needs_recheck || pieces.clone().any(|index| !live.scanned(index as u32)) {
                return Err(StoreFailure::Busy);
            }
            live.restart.admit(file.file_id(), pieces);
            Ok(())
        })
        .map_err(failure)?
    }

    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure> {
        i32::try_from(deadline_ms).map_err(|_| StoreFailure::OutOfRange)?;
        self.call(move |owner| {
            let (live, _) = owner.playback(request)?;
            let result = live.reads.submit(&mut live.native, request, deadline_ms);
            if matches!(result, Err(StoreFailure::Busy)) {
                // A cancelled read may still reserve this piece or its
                // budget. Only a fence can release it before a retry.
                live.authority = None;
            }
            result
        })
        .map_err(failure)?
    }

    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure> {
        self.call(move |owner| {
            let (live, length) = owner.playback(request)?;
            live.reads.poll(&mut live.native, request, length)
        })
        .map_err(failure)?
    }

    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure> {
        self.call(move |owner| {
            // Cleanup must remain possible after a grant is withdrawn.
            let live = match owner.lifetime.access(request.binding) {
                Ok(live) => live,
                Err(DriverError::Closed) => return Ok(()),
                Err(error) => return Err(failure(error)),
            };
            live.reads.cancel(&mut live.native, request)
        })
        .map_err(failure)?
    }
}
