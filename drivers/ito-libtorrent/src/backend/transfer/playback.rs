//! A driver read produces a whole logical piece for the trusted host.
//! Both priority readback and a matching installed route must still hold.

mod requests;

use super::{DriverError, Libtorrent, Live, ManagedWrite};
use crate::backend::Owner;
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver},
    store::StoreFailure,
};
pub(super) use requests::Requests;

fn failure(error: DriverError) -> StoreFailure {
    match error {
        DriverError::Closed => StoreFailure::Closed,
        DriverError::Unauthorized => StoreFailure::Unauthorized,
        DriverError::Invalid => StoreFailure::OutOfRange,
        DriverError::Pending => StoreFailure::Busy,
        DriverError::Native => StoreFailure::Unavailable,
        DriverError::Storage(cause) => cause,
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn cancel_reads(&mut self) -> super::Result<()> {
        self.reads.cancel_all(&mut self.native)?;
        Ok(())
    }
}

impl<W: ManagedWrite> Owner<W> {
    // Only this worker can change the route between authorization and
    // collection. It never waits here for a piece or a future alert.
    fn playback(&mut self, request: PieceRequest) -> Result<(&mut Live<W>, usize), StoreFailure> {
        let live = self.lifetime.access(request.binding).map_err(failure)?;
        if self.control.blocks_payload() {
            return Err(StoreFailure::StalePlan);
        }
        let snapshot = live.pump().map_err(failure)?;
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
            let (live, _) = owner.playback(request)?;
            live.reads.submit(&mut live.native, request, deadline_ms)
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
