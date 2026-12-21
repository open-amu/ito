//! Coalesce by piece only within the original binding and selection. A
//! cancelled native ID remains fenced even if its cleanup needs another turn.

mod flight;

use super::{
    Playback, RangeStatus, ReadTicket, next_read_id,
    window::{Invalidation, Window},
};
use crate::{WorkerError, routing::resolve};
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
        flight::withdraw(self.drivers, &mut self.flights)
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

    fn issue(
        &mut self,
        driver: &R::Driver,
        ticket: ReadTicket,
        grant: PlaybackGrant,
    ) -> Result<(), WorkerError> {
        for i in 0..self.flights.len() {
            let index = self.flights[i].request.index;
            if self.flights[i].active()
                && let Some(deadline) = self.earliest(index)
            {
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
            .map(|cut| u32::try_from(cut.piece_index()).map_err(|_| StoreFailure::OutOfRange))
            .collect::<Result<Vec<_>, _>>()?;
        for index in cuts {
            if self.flights.len() >= PARALLEL {
                break;
            }
            if self.flights.iter().any(|f| f.request.index == index) {
                continue;
            }
            let deadline = self.earliest(index).ok_or(StoreFailure::StalePlan)?;
            let request = PieceRequest {
                binding: grant.binding,
                selection: grant.selection,
                read_id: next_read_id()?,
                index,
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
            let now = Instant::now();
            for reader in self.readers.values_mut() {
                if let Some(window) = reader.window.as_mut()
                    && now < reader.expires
                    && now < window.deadline
                {
                    window.accept(request.index, &bytes)?;
                }
            }
        }
        Ok(())
    }

    fn advance(&mut self, ticket: ReadTicket) -> Result<(), WorkerError> {
        self.refresh_pending()?;
        let grant = self.authorized(ticket.reader)?;
        if self.current(ticket)?.missing().next().is_some() {
            let session = grant.binding.attempt.execution.session;
            let _permit = self.scheduler.dispatch(session.instance)?;
            let driver = resolve(self.drivers, session)?;
            self.issue(driver, ticket, grant)?;
            self.collect(driver, ticket)?;
            self.refresh_pending()?;
            self.authorized(ticket.reader)?;
        }
        Ok(())
    }

    /// Start or service one bounded batch. Missing slices never authorize a
    /// prefix. Poll again on Waiting. Seek with a fresh deadline on TimedOut.
    /// A lost read invalidates only this ticket. Seek again on the same
    /// lease. A damaged piece invalidates all intervals containing it and
    /// needs rechecking. Authority and protocol failures close the group.
    pub fn poll(&mut self, ticket: ReadTicket) -> Result<RangeStatus<'_>, WorkerError> {
        self.current(ticket)?;
        if let Err(error) = self.advance(ticket) {
            if error == WorkerError::Storage(StoreFailure::RequestExpired) {
                let _ = self.close_reader(ticket.reader);
            } else if error != WorkerError::Storage(StoreFailure::Busy) {
                let _ = self.clear();
            }
            return Err(error);
        }
        let reader = self
            .readers
            .get_mut(&ticket.reader)
            .ok_or(StoreFailure::StalePlan)?;
        Ok(Window::report(&mut reader.window)?)
    }
}
