//! Coalesce by piece only within the original binding and selection. A
//! cancelled native ID remains fenced even if its cleanup needs another turn.

mod flight;
mod turn;

use super::{Playback, ReadTicket, next_read_id, window::Invalidation};
use crate::WorkerError;
use flight::Flight;
use ito_ports::{
    files::PayloadRoot,
    playback::{PieceRequest, PlaybackDriver, PlaybackGrant, PlaybackStore},
    session::DriverResolver,
    store::StoreFailure,
};
use std::time::Instant;

const PARALLEL: usize = 8;

pub(super) type Flights = Vec<Flight>;

// Both sources may satisfy siblings, but only under live leases and
// before each ticket's own deadline. Delivery still requires a fresh grant.
pub(super) fn accept<G>(
    readers: &mut std::collections::BTreeMap<super::ReaderId, super::Reader<G>>,
    index: u32,
    range: Option<ito_domain::ByteRange>,
    bytes: &[u8],
) -> Result<(), WorkerError> {
    let now = Instant::now();
    for reader in readers.values_mut() {
        if let Some(window) = reader.window.as_mut()
            && now < reader.expires.get()
            && now < window.deadline
        {
            window.accept(index, range, bytes)?;
        }
    }
    Ok(())
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    fn earliest(&self, index: u32) -> Option<Instant> {
        self.readers
            .values()
            .filter_map(|r| r.window.as_ref())
            .filter(|w| w.wants(index))
            .map(|w| w.deadline)
            .min()
    }

    pub(super) fn refresh(&mut self) -> Result<(), WorkerError> {
        let now = Instant::now();
        for reader in self.readers.values_mut() {
            if let Some(window) = reader.window.as_mut()
                && window.expire(now)
            {
                reader.buffer.resize(0)?;
            }
        }
        for i in 0..self.flights.len() {
            if self.earliest(self.flights[i].request.index).is_none() {
                self.flights[i].retire();
            }
        }
        match self.input {
            super::PlaybackInput::Writer(drivers) => flight::withdraw(drivers, &mut self.flights),
            super::PlaybackInput::Direct(_) => Ok(()),
        }
    }

    // Explicit close and cancellation report cleanup failures. Polling
    // can still serve disjoint requests while retired IDs remain fenced.
    fn refresh_pending(&mut self) -> Result<(), WorkerError> {
        match self.refresh() {
            Err(WorkerError::Storage(StoreFailure::Unavailable | StoreFailure::Busy)) => Ok(()),
            result => result,
        }
    }

    fn invalidate(&mut self, reason: Invalidation) -> Result<(), WorkerError> {
        for reader in self.readers.values_mut() {
            if let Some(window) = &mut reader.window
                && window.invalidate(reason)
            {
                reader.buffer.resize(0)?;
            }
        }
        Ok(())
    }

    // A stale lease must not start native work. Recheck the store once,
    // before this turn's first request or deadline change.
    fn issue(
        &mut self,
        driver: &R::Driver,
        ticket: ReadTicket,
        grant: PlaybackGrant,
    ) -> Result<(), WorkerError> {
        let mut fresh = false;
        let mut admit = |this: &Self| -> Result<(), WorkerError> {
            if !fresh {
                this.authorized(ticket.reader)?;
                fresh = true;
            }
            Ok(())
        };
        for i in 0..self.flights.len() {
            let index = self.flights[i].request.index;
            if self.flights[i].active()
                && let Some(deadline) = self.earliest(index)
            {
                if self.flights[i].moved(deadline) {
                    admit(self)?;
                }
                self.flights[i].update(driver, deadline)?;
                if !self.flights[i].active() {
                    self.invalidate(Invalidation::Lost(ticket, index))?;
                }
            }
        }
        let cuts = self
            .current(ticket)?
            .missing()
            .take(PARALLEL)
            .collect::<Vec<_>>();
        for cut in cuts {
            let index = u32::try_from(cut.piece_index()).map_err(|_| StoreFailure::OutOfRange)?;
            if self.flights.len() >= PARALLEL {
                break;
            }
            if self.flights.iter().any(|f| f.request.index == index) {
                continue;
            }
            let deadline = self.earliest(index).ok_or(StoreFailure::StalePlan)?;
            admit(self)?;
            let request = PieceRequest {
                binding: grant.binding()?,
                selection: grant.selection,
                file: grant.file.file_id(),
                read_id: next_read_id()?,
                index,
                range: (cut.piece_length() > ito_engine::playback::CACHE_BYTES)
                    .then_some(cut.piece_range()),
            };
            let Some(flight) = Flight::issue(driver, request, deadline)? else {
                break;
            };
            let lost = !flight.active();
            self.flights.push(flight);
            if lost {
                self.invalidate(Invalidation::Lost(ticket, index))?;
                break;
            }
        }
        Ok(())
    }

    fn collect(&mut self, driver: &R::Driver, ticket: ReadTicket) -> Result<(), WorkerError> {
        for i in (0..self.flights.len()).rev() {
            if !self.flights[i].active() {
                continue;
            }
            let request = self.flights[i].request;
            let bytes = match driver.poll_piece(request) {
                Ok(Some(bytes)) => bytes,
                Ok(None) | Err(StoreFailure::Busy) => continue,
                Err(StoreFailure::Unavailable) => {
                    self.flights[i].retire();
                    self.invalidate(Invalidation::Lost(ticket, request.index))?;
                    continue;
                }
                Err(StoreFailure::PieceRecheckRequired { piece_index }) => {
                    if piece_index != request.index {
                        return Err(WorkerError::UnmatchedReply);
                    }
                    self.flights[i].retire();
                    self.invalidate(Invalidation::Damaged(piece_index))?;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            self.flights.swap_remove(i);
            accept(&mut self.readers, request.index, request.range, &bytes)?;
        }
        Ok(())
    }
}
