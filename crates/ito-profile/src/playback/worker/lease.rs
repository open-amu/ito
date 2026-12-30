//! Only the task worker holds the physical lease. Retire an old ticket
//! before starting the next seek, even if the old caller has timed out.

use super::super::{
    Driver, PlaybackReader, PlaybackWake, ProfileError, Shared, StoreFailure, reader::ReadRequest,
};
use ito_domain::FileId;
use ito_fs::Root;
use ito_runtime::{
    Playback, WorkerError,
    playback::{OwnedRangeStatus, ReadTicket, ReaderId},
};
use ito_sqlite::SqliteStore;
use std::{
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

type Owner<'a> = Playback<'a, SqliteStore, Root, Driver>;

pub(super) struct Lease {
    reader: ReaderId,
    expires: Instant,
    requests: Receiver<ReadRequest>,
    pending: Option<(ReadTicket, ReadRequest)>,
}

impl Lease {
    pub(super) fn open(
        owner: &mut Owner<'_>,
        shared: &Arc<Shared>,
        wake: &Arc<PlaybackWake>,
        file: FileId,
    ) -> Result<(Self, PlaybackReader), ProfileError> {
        let reader = owner.open(file)?;
        let expires = owner.lease_deadline(reader)?;
        let (send, requests) = mpsc::sync_channel(1);
        let lease = Self {
            reader,
            expires,
            requests,
            pending: None,
        };
        Ok((lease, PlaybackReader::new(shared, wake, send)))
    }

    pub(super) fn wait(&self, now: Instant) -> Duration {
        let remaining = self.expires.saturating_duration_since(now);
        match &self.pending {
            Some((_, request)) => remaining
                .min(request.deadline.saturating_duration_since(now))
                .min(Duration::from_millis(25)),
            None => remaining,
        }
    }

    pub(super) fn service(&mut self, owner: &mut Owner<'_>) -> bool {
        if Instant::now() >= self.expires || owner.lease_deadline(self.reader).is_err() {
            self.release(owner);
            return false;
        }
        match self.requests.try_recv() {
            // Disconnecting a channel does not discard an already queued seek.
            Ok(request) if request.cancelled.load(Ordering::Acquire) => {
                self.release(owner);
                return false;
            }
            Ok(request) => self.seek(owner, request),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.release(owner);
                return false;
            }
        }
        if let Some((ticket, request)) = self.pending.take() {
            if request.cancelled.load(Ordering::Acquire) {
                self.release(owner);
                return false;
            }
            if Instant::now() >= request.deadline {
                let _ = owner.cancel(ticket);
                let _ = request.reply.try_send(Ok(None));
                return true;
            }
            let response = match owner.poll_owned(ticket) {
                Ok(OwnedRangeStatus::Waiting(_))
                | Err(WorkerError::Storage(StoreFailure::Busy)) => {
                    self.pending = Some((ticket, request));
                    return true;
                }
                Ok(OwnedRangeStatus::TimedOut(_)) => Ok(None),
                Ok(OwnedRangeStatus::Ready(bytes)) => Ok(Some(bytes)),
                Err(error) => Err(error.into()),
            };
            let _ = request.reply.try_send(response);
        }
        true
    }

    fn seek(&mut self, owner: &mut Owner<'_>, request: ReadRequest) {
        // A caller can start another read as soon as its own wait times out.
        if let Some((ticket, old)) = self.pending.take() {
            let _ = owner.cancel(ticket);
            let _ = old.reply.try_send(Ok(None));
        }
        if Instant::now() >= request.deadline {
            let _ = request.reply.try_send(Ok(None));
            return;
        }
        match owner.seek(
            self.reader,
            request.offset,
            request.length,
            request.deadline,
        ) {
            Ok(ticket) => self.pending = Some((ticket, request)),
            Err(error) => {
                let _ = request.reply.try_send(Err(error.into()));
            }
        }
    }

    pub(super) fn release(&self, owner: &mut Owner<'_>) {
        // The guard is retired before native withdrawal. Failed withdrawals
        // remain fenced and are retried by the group, including at close.
        let _ = owner.close_reader(self.reader);
    }
}
