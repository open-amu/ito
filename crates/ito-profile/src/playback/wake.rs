//! Opening the first reader and retiring the last share one lock so an
//! accepted request cannot be stranded between playback workers.

mod interrupt;
pub(super) use interrupt::Interrupt;

use super::{ControlVersion, FileId, PlaybackReader, ProfileError, StoreFailure, reader::Requests};
use std::{
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

// Bound outstanding open requests separately from admitted reader leases.
pub(super) const OPEN_LIMIT: usize = 16;

type OpenResult = Result<Arc<Requests>, ProfileError>;

pub(super) struct OpenReply {
    pub(super) result: Receiver<OpenResult>,
    pub(super) interrupt: Interrupt,
}

pub(super) struct Open {
    pub(super) file: FileId,
    pub(super) reply: Arc<SyncSender<OpenResult>>,
    deadline: Instant,
    cancelled: Option<Arc<AtomicBool>>,
}

impl Open {
    pub(super) fn check(&self) -> Result<(), ProfileError> {
        if self
            .cancelled
            .as_ref()
            .is_some_and(|signal| signal.load(Ordering::Acquire))
        {
            return Err(ProfileError::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(StoreFailure::Busy.into());
        }
        Ok(())
    }
}

#[derive(Default)]
enum Inbox {
    #[default]
    Idle,
    Ready(Vec<Open>),
    Closed,
}

/// A single worker consumes up to sixteen queued opens and a coalesced
/// wakeup. Closing rejects new arrivals and disconnects every queued opener.
/// Track one weak reply per pending call so shutdown can interrupt callers
/// even while the worker is in the driver. Prune on admission and close.
#[derive(Default)]
pub(super) struct PlaybackWake {
    inbox: Mutex<Inbox>,
    changed: Condvar,
    waiters: Mutex<Vec<Interrupt>>,
    #[cfg(test)]
    pub(super) before_copy: Mutex<Option<Instant>>,
    #[cfg(test)]
    pub(super) advance: Mutex<Option<(Instant, SyncSender<()>)>>,
    #[cfg(test)]
    pub(super) after_reply: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(super) before_delivery: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl PlaybackWake {
    #[cfg(test)]
    pub(super) fn advance_to(&self, now: Instant) {
        let (done, waited) = mpsc::sync_channel(1);
        *self.advance.lock().expect("test clock") = Some((now, done));
        self.notify();
        waited
            .recv_timeout(Duration::from_secs(5))
            .expect("expiry turn");
    }

    pub(super) fn is_closed(&self) -> bool {
        matches!(
            *self.inbox.lock().unwrap_or_else(PoisonError::into_inner),
            Inbox::Closed
        )
    }

    pub(super) fn supersede(&self, current: ControlVersion, requested: ControlVersion) {
        // The caller read the task before taking the registration lock.
        // A delayed open must never revoke a newer reader's lease.
        if requested.get() > current.get() {
            self.close();
        }
    }

    pub(super) fn open(
        &self,
        file: FileId,
        deadline: Instant,
        reader: Option<&PlaybackReader>,
    ) -> Result<OpenReply, ProfileError> {
        let mut inbox = self.inbox.lock().map_err(|_| ProfileError::Thread)?;
        if matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Ready(Vec::new());
        }
        let Inbox::Ready(opens) = &mut *inbox else {
            // The old worker is retiring. Retry once its join is visible.
            return Err(StoreFailure::Busy.into());
        };
        if opens.len() == OPEN_LIMIT {
            opens.retain(|open| {
                if let Err(error) = open.check() {
                    let _ = open.reply.try_send(Err(error));
                    return false;
                }
                true
            });
        }
        if opens.len() == OPEN_LIMIT {
            return Err(StoreFailure::Busy.into());
        }
        let (reply, result) = mpsc::sync_channel(1);
        let reply = Arc::new(reply);
        let interrupt = Interrupt::Open(Arc::downgrade(&reply));
        opens.push(Open {
            file,
            reply,
            deadline,
            cancelled: reader.map(PlaybackReader::cancellation),
        });
        self.changed.notify_one();
        drop(inbox);
        self.track(interrupt.clone());
        Ok(OpenReply { result, interrupt })
    }

    pub(super) fn notify(&self) {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Ready(Vec::new());
            self.changed.notify_one();
        }
    }

    pub(super) fn read(&self, reply: Interrupt) {
        self.track(reply);
        self.notify();
    }

    fn track(&self, reply: Interrupt) {
        let mut waiters = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_closed() {
            reply.send(ProfileError::ReaderClosed);
            return;
        }
        waiters.retain(Interrupt::pending);
        waiters.push(reply);
    }

    pub(super) fn take(&self, idle: bool, wait: Duration) -> Option<Vec<Open>> {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if idle && matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Closed;
            return None;
        }
        let (mut inbox, _) = self
            .changed
            .wait_timeout_while(inbox, wait, |slot| matches!(slot, Inbox::Idle))
            .unwrap_or_else(PoisonError::into_inner);
        match &mut *inbox {
            Inbox::Idle => Some(Vec::new()),
            Inbox::Ready(opens) => {
                let batch = std::mem::take(opens);
                *inbox = Inbox::Idle;
                Some(batch)
            }
            Inbox::Closed => None,
        }
    }

    pub(super) fn close(&self) {
        *self.inbox.lock().unwrap_or_else(PoisonError::into_inner) = Inbox::Closed;
        self.changed.notify_one();
        let mut waiters = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        for reply in waiters.drain(..) {
            reply.send(ProfileError::ReaderClosed);
        }
    }
}
