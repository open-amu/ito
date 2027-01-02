//! One poll turn issues and collects native work for a ticket. Only the
//! store recheck at its end can turn assembled bytes into a delivery.

use crate::playback::{Playback, RangeStatus, ReadTicket, window::Window};
use crate::{WorkerError, routing::resolve};
use ito_ports::{
    files::PayloadRoot,
    playback::{PlaybackDriver, PlaybackStore},
    session::DriverResolver,
    store::StoreFailure,
};

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    // Collecting a reply needs no fresh decision. The recheck after it
    // still reports revocation before an expired lease.
    fn advance(&mut self, ticket: ReadTicket) -> Result<(), WorkerError> {
        self.refresh_pending()?;
        if let Some(grant) = self.leased(ticket.reader)?
            && self.current(ticket)?.missing().next().is_some()
        {
            match self.input {
                crate::playback::PlaybackInput::Writer(drivers) => {
                    let session = grant.binding()?.attempt.execution.session;
                    let _permit = self.scheduler.dispatch(session.instance)?;
                    let driver = resolve(drivers, session)?;
                    self.issue(driver, ticket, grant)?;
                    self.collect(driver, ticket)?;
                }
                crate::playback::PlaybackInput::Direct(_) => self.read_direct(ticket, grant)?,
            }
            self.refresh_pending()?;
        }
        // Every physical slice has its own root, lease and path audit.
        // Audit the full group again before each loan, even on a cache hit
        // or a second poll of an already assembled window.
        if let Some(crate::playback::Active::Direct { state, .. }) = &self.active
            && self.current(ticket)?.ready()
        {
            state.check_pins()?;
        }
        self.authorized(ticket.reader).map(drop)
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
