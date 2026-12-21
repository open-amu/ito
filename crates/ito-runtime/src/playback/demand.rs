//! Coalesce by piece only within the original binding and selection. A
//! cancelled native ID remains fenced even if its cleanup needs another turn.

use super::{Playback, RangeStatus, ReadTicket, next_read_id};
use crate::{WorkerError, routing::resolve};
use ito_ports::{
    files::PayloadRoot,
    playback::{PieceRequest, PlaybackDriver, PlaybackGrant, PlaybackStore},
    session::DriverResolver,
    store::StoreFailure,
};
use std::time::Instant;

const PARALLEL: usize = 8;

pub(super) type Flights = Vec<Flight>;
pub(super) struct Flight {
    request: PieceRequest,
    deadline: Instant,
    cancelled: bool,
}

fn remaining(deadline: Instant) -> u32 {
    let millis = deadline
        .saturating_duration_since(Instant::now())
        .as_millis();
    u32::try_from(millis).unwrap_or(u32::MAX).max(1)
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

    // Mark every obsolete ID first. Never let one unavailable cancellation
    // leave another retired request eligible for handoff.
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
                self.flights[i].cancelled = true;
            }
        }
        let mut first = None;
        for i in (0..self.flights.len()).rev() {
            let flight = &self.flights[i];
            if !flight.cancelled {
                continue;
            }
            let request = flight.request;
            let result = resolve(self.drivers, request.binding.attempt.execution.session)
                .and_then(|driver| Ok(driver.cancel_piece(request)?));
            match result {
                Ok(())
                | Err(WorkerError::Storage(StoreFailure::StalePlan | StoreFailure::Closed)) => {
                    self.flights.swap_remove(i);
                }
                Err(error) => {
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    fn issue(
        &mut self,
        driver: &R::Driver,
        ticket: ReadTicket,
        grant: PlaybackGrant,
    ) -> Result<(), WorkerError> {
        for i in 0..self.flights.len() {
            let request = self.flights[i].request;
            if let Some(deadline) = self.earliest(request.index)
                && deadline != self.flights[i].deadline
            {
                match driver.request_piece(request, remaining(deadline)) {
                    Ok(()) => self.flights[i].deadline = deadline,
                    Err(StoreFailure::Busy) => continue,
                    Err(error) => return Err(error.into()),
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
            match driver.request_piece(request, remaining(deadline)) {
                Ok(()) => self.flights.push(Flight {
                    request,
                    deadline,
                    cancelled: false,
                }),
                Err(StoreFailure::Busy) => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn collect(&mut self, driver: &R::Driver) -> Result<(), WorkerError> {
        for i in (0..self.flights.len()).rev() {
            let request = self.flights[i].request;
            let bytes = match driver.poll_piece(request) {
                Ok(Some(bytes)) => bytes,
                Ok(None) | Err(StoreFailure::Busy) => continue,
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
        self.refresh()?;
        let grant = self.authorized(ticket.reader)?;
        if matches!(self.current(ticket)?.status(), RangeStatus::Waiting(_)) {
            let session = grant.binding.attempt.execution.session;
            let _permit = self.scheduler.dispatch(session.instance)?;
            let driver = resolve(self.drivers, session)?;
            self.issue(driver, ticket, grant)?;
            self.collect(driver)?;
            self.refresh()?;
            self.authorized(ticket.reader)?;
        }
        Ok(())
    }

    /// Start or service one bounded batch. Missing slices never authorize a
    /// prefix. Poll again on Waiting. Seek with a fresh deadline on TimedOut.
    /// A failed authorization or lost read invalidates the affected generation.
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
        Ok(self.current(ticket)?.status())
    }
}
