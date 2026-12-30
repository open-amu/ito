//! Move the window and its reservation together. A queued reply can outlive
//! the grant, a seek or the entire reader, so delivery must check all three.

use super::{Playback, RangeStatus, ReadTicket, ReaderId, lease::LeaseDeadline};
use crate::{WorkerError, scheduler::Reservation};
use ito_domain::ByteRange;
use ito_ports::{
    acceptance::Scope,
    files::PayloadRoot,
    playback::{PlaybackDriver, PlaybackGrant, PlaybackStore},
    session::DriverResolver,
    store::StoreFailure,
};
use std::{
    sync::{Arc, Weak, atomic::AtomicBool},
    time::Instant,
};

/// One bounded poll for a consumer on a different thread.
pub enum OwnedRangeStatus {
    /// Keep polling this ticket until its deadline.
    Waiting(ByteRange),
    /// The first missing interval. Seek again for a new deadline.
    TimedOut(ByteRange),
    /// The ticket has been consumed. Deliver once or discard the whole reply.
    Ready(PlaybackBuffer),
}

/// One complete window, still charged to the original profile. Copying or
/// dropping it releases the reservation even if delivery fails.
///
/// ```
/// use ito_runtime::playback::PlaybackBuffer;
/// fn discard(reply: PlaybackBuffer) { drop(reply); }
/// ```
///
/// ```compile_fail
/// use ito_runtime::playback::PlaybackBuffer;
/// fn bypass_grant(reply: PlaybackBuffer) -> Box<[u8]> { reply.data }
/// ```
pub struct PlaybackBuffer {
    scope: Scope,
    grant: Weak<PlaybackGrant>,
    expires: Arc<LeaseDeadline>,
    deadline: Instant,
    data: Box<[u8]>,
    reservation: Reservation,
}

impl PlaybackBuffer {
    /// Deliver through the original store into an exact-size slice. The
    /// destination is untouched on expiry, replacement or authorization loss.
    /// A successful copy renews the lease for thirty seconds.
    pub fn copy_to<S: PlaybackStore>(
        self,
        store: &S,
        output: &mut [u8],
    ) -> Result<(), WorkerError> {
        let running = AtomicBool::new(false);
        self.copy_to_unless_cancelled(store, output, &running, &running)
            .map(|_| ())
    }

    /// Recheck profile shutdown and reader cancellation after the store
    /// call, at the point of renewal. Shutdown returns `Closed`, cancellation
    /// returns false. Both discard the reply without copying or renewing.
    /// A copy already begun finishes.
    pub fn copy_to_unless_cancelled<S: PlaybackStore>(
        self,
        store: &S,
        output: &mut [u8],
        cancelled: &AtomicBool,
        closing: &AtomicBool,
    ) -> Result<bool, WorkerError> {
        if output.len() != self.data.len() {
            return Err(StoreFailure::OutOfRange.into());
        }
        self.reservation.check_open()?;
        // Release the temporary strong reference before the storage call.
        // A concurrent seek must still revoke this reply during the recheck.
        let grant = *self.grant.upgrade().ok_or(StoreFailure::StalePlan)?;
        store.recheck_playback(self.scope, grant)?;
        self.reservation.check_open()?;
        if !self
            .expires
            .renew(self.deadline, &self.grant, cancelled, closing)?
        {
            return Ok(false);
        }
        output.copy_from_slice(&self.data);
        Ok(true)
    }
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    /// Release an idle reader at this time. Recheck before releasing as
    /// a successful owned delivery may have extended the lease. A seek or
    /// a queued reply alone does not extend it.
    pub fn lease_deadline(&self, reader_id: ReaderId) -> Result<Instant, WorkerError> {
        Ok(self
            .readers
            .get(&reader_id)
            .ok_or(StoreFailure::StalePlan)?
            .expires
            .get())
    }

    /// Like [Self::poll], but transfer a complete window to one recipient.
    /// A later seek or closing this reader invalidates an undelivered reply.
    /// Waiting and timeout keep the same ticket semantics as [Self::poll].
    pub fn poll_owned(&mut self, ticket: ReadTicket) -> Result<OwnedRangeStatus, WorkerError> {
        match self.poll(ticket)? {
            RangeStatus::Waiting(gap) => return Ok(OwnedRangeStatus::Waiting(gap)),
            RangeStatus::TimedOut(gap) => return Ok(OwnedRangeStatus::TimedOut(gap)),
            RangeStatus::Ready(_) => {}
        }
        let reader = self
            .readers
            .get_mut(&ticket.reader)
            .ok_or(StoreFailure::StalePlan)?;
        let window = reader.window.take().ok_or(StoreFailure::StalePlan)?;
        let deadline = window.deadline;
        let data = window.into_ready()?;
        let grant = Arc::downgrade(reader.handoff.insert(Arc::new(reader.grant)));
        Ok(OwnedRangeStatus::Ready(PlaybackBuffer {
            scope: self.scope,
            grant,
            expires: Arc::clone(&reader.expires),
            deadline,
            data,
            reservation: std::mem::replace(&mut reader.buffer, Reservation::new(self.scheduler)),
        }))
    }
}
