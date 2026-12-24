//! Losing a response also retires its ID. Other readers of the piece
//! must never rejoin it, even while driver cleanup is unavailable.

use crate::{WorkerError, routing::resolve};
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver},
    session::DriverResolver,
    store::StoreFailure,
};
use std::time::Instant;

pub(in crate::playback) struct Flight {
    pub(super) request: PieceRequest,
    phase: Phase,
}

enum Phase {
    Active(Instant),
    Withdrawing,
}

impl Flight {
    pub(super) fn issue(
        driver: &(impl PlaybackDriver + ?Sized),
        request: PieceRequest,
        deadline: Instant,
    ) -> Result<Option<Self>, StoreFailure> {
        let phase = match driver.request_piece(request, remaining(deadline)) {
            Ok(()) => Phase::Active(deadline),
            Err(StoreFailure::Busy) => return Ok(None),
            Err(StoreFailure::Unavailable) => Phase::Withdrawing,
            Err(error) => return Err(error),
        };
        Ok(Some(Self { request, phase }))
    }

    pub(super) fn active(&self) -> bool {
        matches!(self.phase, Phase::Active(_))
    }

    // Only an active flight with a new deadline calls the driver again.
    pub(super) fn moved(&self, deadline: Instant) -> bool {
        matches!(self.phase, Phase::Active(previous) if previous != deadline)
    }

    pub(super) fn update(
        &mut self,
        driver: &(impl PlaybackDriver + ?Sized),
        deadline: Instant,
    ) -> Result<(), StoreFailure> {
        if self.moved(deadline) {
            match driver.request_piece(self.request, remaining(deadline)) {
                Ok(()) => self.phase = Phase::Active(deadline),
                Err(StoreFailure::Busy) => {}
                Err(StoreFailure::Unavailable) => self.retire(),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(super) fn retire(&mut self) {
        self.phase = Phase::Withdrawing;
    }
}

fn remaining(deadline: Instant) -> u32 {
    let millis = deadline
        .saturating_duration_since(Instant::now())
        .as_millis();
    u32::try_from(millis).unwrap_or(u32::MAX).max(1)
}

// Mark every obsolete ID before starting this pass. Retry each outstanding
// cancellation independently, retaining its slot until acknowledged.
pub(super) fn withdraw<R: DriverResolver<Driver: PlaybackDriver> + ?Sized>(
    drivers: &R,
    flights: &mut Vec<Flight>,
) -> Result<(), WorkerError> {
    let mut first = None;
    for i in (0..flights.len()).rev() {
        if flights[i].active() {
            continue;
        }
        let request = flights[i].request;
        let result = resolve(drivers, request.binding.attempt.execution.session)
            .and_then(|driver| Ok(driver.cancel_piece(request)?));
        match result {
            Ok(()) | Err(WorkerError::Storage(StoreFailure::StalePlan | StoreFailure::Closed)) => {
                flights.swap_remove(i);
            }
            Err(error @ WorkerError::Storage(StoreFailure::Busy | StoreFailure::Unavailable)) => {
                first.get_or_insert(error);
            }
            // A delayed cancellation must not mask a subsequent authority failure.
            Err(error) => first = Some(error),
        }
    }
    first.map_or(Ok(()), Err)
}
