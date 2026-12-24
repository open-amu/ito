//! A driver read produces a whole logical piece for the trusted host.
//! Both priority readback and a matching installed route must still hold.

mod requests;

use super::{DriverError, Libtorrent, Live, ManagedWrite, TorrentLayout, failure};
use crate::backend::Owner;
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver},
    store::StoreFailure,
};
pub(super) use requests::Requests;
use std::rc::Rc;

enum ReadTurn {
    Request,
    Poll,
}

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
    fn playback(
        &mut self,
        request: PieceRequest,
        turn: ReadTurn,
    ) -> Result<(&mut Live<W>, usize), StoreFailure> {
        let live = self.lifetime.access(request.binding).map_err(failure)?;
        if self.shutdown.fenced() || self.control.blocks_payload() {
            return Err(StoreFailure::StalePlan);
        }
        // New work always inspects. Reconcile notices taken by a poll
        // before looking at any reply, within this same owner job.
        let cached = match turn {
            ReadTurn::Request => None,
            ReadTurn::Poll => live.collect_turn().map_err(failure)?,
        };
        let snapshot = match cached {
            Some(snapshot) => snapshot,
            None => live.pump().map_err(failure)?,
        };
        if !snapshot.checked {
            return Err(StoreFailure::Unavailable);
        }
        if snapshot.paused {
            return Err(StoreFailure::StalePlan);
        }
        if !live.selected(request.selection, &snapshot) {
            return Err(StoreFailure::Unauthorized);
        }
        let length = live.disk.selected_piece_length(request.index)?;
        Ok((live, length))
    }
}

impl<W: ManagedWrite> PlaybackDriver for Libtorrent<W> {
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure> {
        i32::try_from(deadline_ms).map_err(|_| StoreFailure::OutOfRange)?;
        self.call(move |owner| {
            let (live, _) = owner.playback(request, ReadTurn::Request)?;
            live.reads.submit(&mut live.native, request, deadline_ms)
        })
        .map_err(failure)?
    }

    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure> {
        self.call(move |owner| {
            let (live, length) = owner.playback(request, ReadTurn::Poll)?;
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
