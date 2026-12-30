//! Bind each reader to an authenticated file and pin the shared drain lock
//! until explicit close. Seeking never extends that lease.

use super::{
    Playback, ReadTicket, ReaderId, WindowGeneration, lease::LeaseDeadline, window::Window,
};
use crate::{
    WorkerError,
    files::group_bytes,
    routing::resolve,
    scheduler::{Permit, Reservation},
};
use ito_domain::FileId;
use ito_engine::playback::plan_range;
use ito_ports::{
    files::PayloadRoot,
    playback::{PlaybackDriver, PlaybackGrant, PlaybackStore},
    session::DriverResolver,
    store::StoreFailure,
};
use std::{sync::Arc, time::Instant};

pub(super) struct Reader<G> {
    pub grant: PlaybackGrant,
    pub window: Option<Window>,
    // Cancelling a window must not make its ticket valid on the next seek.
    last_generation: Option<WindowGeneration>,
    pub buffer: Reservation,
    // The last detached window loses permission on seek or reader close.
    pub(super) handoff: Option<Arc<PlaybackGrant>>,
    pub expires: Arc<LeaseDeadline>,
    _guard: G,
    permit: Permit,
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    /// Open a 30-second lease. Reopen after expiry or any change to intent.
    /// Use the same group for all concurrent readers of this task.
    pub fn open(&mut self, file: FileId) -> Result<ReaderId, WorkerError> {
        let permit = self.scheduler.ordinary(
            size_of::<Reader<F::PayloadGuard>>()
                + usize::try_from(ito_engine::playback::WINDOW_PIECES)
                    .map_err(|_| StoreFailure::OutOfRange)?,
        )?;
        let grant = self
            .store
            .playback_grant(self.scope, self.task, self.selection, file)?;
        let execution = grant.binding.attempt.execution;
        if grant.selection != self.selection
            || grant.file.manifest_id() != self.selection.manifest_id
            || grant.file.file_id() != file
            || execution.task != self.task
            || self.readers.values().any(|reader| {
                reader.grant.binding != grant.binding
                    || reader.grant.control_version != grant.control_version
            })
        {
            return Err(StoreFailure::StalePlan.into());
        }
        resolve(self.drivers, execution.session)?;
        let history = self.scope.history();
        let count = self.store.target_count(history, self.task)?;
        let scratch = self.scheduler.ordinary(group_bytes(count)?)?;
        let base = self.store.manifest(history, self.task)?;
        if base.root != self.root.identity()? || base.artifacts.len() != count {
            return Err(StoreFailure::Unauthorized.into());
        }
        let guard = self.root.guard_payloads(&base)?;
        drop(base);
        drop(scratch);
        self.store.recheck_playback(self.scope, grant)?;
        permit.check_open()?;
        let reader_id = ReaderId::issue()?;
        if self.registration.is_none() {
            self.registration = Some(self.scheduler.register_playback(self.task)?);
        }
        self.readers.insert(
            reader_id,
            Reader {
                grant,
                window: None,
                last_generation: None,
                buffer: Reservation::new(self.scheduler),
                handoff: None,
                expires: Arc::new(LeaseDeadline::new(Instant::now())),
                _guard: guard,
                permit,
            },
        );
        Ok(reader_id)
    }

    // An open, unexpired lease only permits native work. Delivery and a
    // new window also need the store's current decision.
    pub(super) fn leased(&self, reader_id: ReaderId) -> Result<Option<PlaybackGrant>, WorkerError> {
        let reader = self
            .readers
            .get(&reader_id)
            .ok_or(StoreFailure::StalePlan)?;
        reader.permit.check_open()?;
        Ok((Instant::now() < reader.expires.get()).then_some(reader.grant))
    }

    pub(super) fn authorized(&self, reader_id: ReaderId) -> Result<PlaybackGrant, WorkerError> {
        let reader = self
            .readers
            .get(&reader_id)
            .ok_or(StoreFailure::StalePlan)?;
        reader.permit.check_open()?;
        self.store.recheck_playback(self.scope, reader.grant)?;
        if Instant::now() >= reader.expires.get() {
            return Err(StoreFailure::RequestExpired.into());
        }
        Ok(reader.grant)
    }

    /// Replace one reader's full interval. All bounds are checked before
    /// invalidating the previous ticket. Only [Self::poll] starts native work.
    pub fn seek(
        &mut self,
        reader_id: ReaderId,
        offset: i64,
        length: i64,
        deadline: Instant,
    ) -> Result<ReadTicket, WorkerError> {
        let grant = self.authorized(reader_id)?;
        let plan = plan_range(grant.file, offset, length)?;
        let size =
            usize::try_from(plan.file_range().length()).map_err(|_| StoreFailure::OutOfRange)?;
        let reader = self
            .readers
            .get_mut(&reader_id)
            .ok_or(StoreFailure::StalePlan)?;
        let ticket = ReadTicket::issue(reader_id, reader.last_generation)?;
        reader.buffer.replace(size, &mut reader.window)?;
        reader.handoff = None;
        // Withdraw sole interest before installing the next generation.
        // A failed cancellation must not leave the old ticket deliverable.
        if let Err(error) = self.refresh() {
            self.readers
                .get_mut(&reader_id)
                .ok_or(StoreFailure::StalePlan)?
                .buffer
                .resize(0)?;
            return Err(error);
        }
        let reader = self
            .readers
            .get_mut(&reader_id)
            .ok_or(StoreFailure::StalePlan)?;
        reader.last_generation = Some(ticket.window_generation);
        reader.window = Some(Window::new(
            ticket,
            deadline.min(reader.expires.get()),
            plan,
            size,
        ));
        Ok(ticket)
    }

    pub(super) fn current(&self, ticket: ReadTicket) -> Result<&Window, StoreFailure> {
        self.readers
            .get(&ticket.reader)
            .and_then(|r| r.window.as_ref())
            .filter(|w| w.ticket == ticket)
            .ok_or(StoreFailure::StalePlan)
    }

    /// Stop only this generation. A stale cancellation cannot affect its successor.
    pub fn cancel(&mut self, ticket: ReadTicket) -> Result<(), WorkerError> {
        self.current(ticket)?;
        let reader = self
            .readers
            .get_mut(&ticket.reader)
            .ok_or(StoreFailure::StalePlan)?;
        reader.window = None;
        reader.buffer.resize(0)?;
        self.refresh()
    }

    /// Revoke all copies of this reader ID and return its physical guard.
    pub fn close_reader(&mut self, reader_id: ReaderId) -> Result<(), WorkerError> {
        self.readers
            .remove(&reader_id)
            .ok_or(StoreFailure::StalePlan)?;
        self.refresh()?;
        if self.readers.is_empty() {
            self.registration = None;
        }
        Ok(())
    }
}
