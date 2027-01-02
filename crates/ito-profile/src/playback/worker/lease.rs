//! Only the task worker holds the physical lease. Retire an old ticket
//! before starting the next seek, even if the old caller has timed out.

use super::super::{
    Driver, PlaybackWake, ProfileError, StoreFailure,
    reader::{ReadRequest, Requests},
};
use ito_domain::FileId;
use ito_fs::Root;
use ito_runtime::{
    Playback, WorkerError,
    playback::{OwnedRangeStatus, ReadTicket, ReaderId},
};
use ito_sqlite::SqliteStore;
use std::{
    sync::{Arc, Weak, atomic::Ordering},
    time::{Duration, Instant},
};

pub(super) type Owner<'a> = Playback<'a, SqliteStore, Root, Driver>;

/// One physical guard and at most one ticket per admitted reader. A
/// dropped handle, cancelled read, idle deadline or worker exit releases it.
pub(super) struct Lease {
    reader: ReaderId,
    file: FileId,
    requests: Weak<Requests>,
    pending: Option<(ReadTicket, ReadRequest)>,
}

impl Lease {
    pub(super) fn open(
        owner: &mut Owner<'_>,
        wake: &Arc<PlaybackWake>,
        file: FileId,
    ) -> Result<(Self, Arc<Requests>), ProfileError> {
        let reader = owner.open(file)?;
        let requests = Requests::new(wake);
        let lease = Self {
            reader,
            file,
            requests: Arc::downgrade(&requests),
            pending: None,
        };
        Ok((lease, requests))
    }

    pub(super) fn wait(&self, owner: &Owner<'_>, now: Instant) -> Duration {
        let remaining = owner
            .lease_deadline(self.reader)
            .unwrap_or(now)
            .saturating_duration_since(now);
        match &self.pending {
            Some((_, request)) => remaining
                .min(request.deadline.saturating_duration_since(now))
                .min(Duration::from_millis(25)),
            None => remaining,
        }
    }

    pub(super) fn service(
        &mut self,
        owner: &mut Owner<'_>,
        now: Instant,
        direct: Option<&super::direct::Review<'_>>,
    ) -> bool {
        let Some(requests) = self.requests.upgrade() else {
            self.release(owner);
            return false;
        };
        let Ok(expires) = owner.lease_deadline(self.reader) else {
            self.release(owner);
            return false;
        };
        if now >= expires {
            // Publish expiry before revoking the detached reply. A sibling
            // can keep the group alive, but cannot preserve this grant.
            requests.expire();
            self.release(owner);
            return false;
        }
        if let Some(request) = requests.take() {
            if request.cancelled.load(Ordering::Acquire) {
                self.release(owner);
                return false;
            }
            if !self.seek(owner, &requests, request) {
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
                Ok(OwnedRangeStatus::Waiting(_)) => {
                    if direct.is_some() {
                        requests.wake.notify();
                    }
                    self.pending = Some((ticket, request));
                    return true;
                }
                Err(WorkerError::Storage(StoreFailure::Busy)) => {
                    self.pending = Some((ticket, request));
                    return true;
                }
                Err(WorkerError::Storage(StoreFailure::RequestExpired)) => {
                    requests.expire();
                    self.release(owner);
                    return false;
                }
                Ok(OwnedRangeStatus::TimedOut(_)) if Instant::now() >= expires => {
                    requests.expire();
                    self.release(owner);
                    return false;
                }
                Ok(OwnedRangeStatus::TimedOut(_)) => Ok(None),
                Ok(OwnedRangeStatus::Ready(bytes)) => Ok(Some(bytes)),
                Err(WorkerError::Storage(error)) if let Some(review) = direct => {
                    review.failed(self.file, error);
                    Err(error.into())
                }
                Err(error) => Err(error.into()),
            };
            let _ = request.reply.try_send(response);
            #[cfg(test)]
            if let Some(hold) = requests
                .wake
                .after_reply
                .lock()
                .expect("worker gate")
                .take()
            {
                hold();
            }
        }
        true
    }

    fn seek(&mut self, owner: &mut Owner<'_>, requests: &Requests, request: ReadRequest) -> bool {
        if let Some((ticket, old)) = self.pending.take() {
            let _ = owner.cancel(ticket);
            let _ = old.reply.try_send(Ok(None));
        }
        if Instant::now() >= request.deadline {
            let _ = request.reply.try_send(Ok(None));
            return true;
        }
        match owner.seek(
            self.reader,
            request.offset,
            request.length,
            request.deadline,
        ) {
            Ok(ticket) => self.pending = Some((ticket, request)),
            Err(WorkerError::Storage(StoreFailure::RequestExpired)) => {
                // Authorization can cross the deadline after the idle scan.
                requests.expire();
                self.release(owner);
                return false;
            }
            Err(error) => {
                let _ = request.reply.try_send(Err(error.into()));
            }
        }
        true
    }

    pub(super) fn release(&self, owner: &mut Owner<'_>) {
        // The guard is retired before native withdrawal. Failed withdrawals
        // remain fenced and are retried by the group, including at close.
        if let Some(requests) = self.requests.upgrade() {
            requests.close();
        }
        let _ = owner.close_reader(self.reader);
    }
}
