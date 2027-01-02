//! Opening the first reader and retiring the last share one lock so an
//! accepted request cannot be stranded between playback workers.

mod interrupt;
mod queue;
pub(super) use interrupt::Interrupt;
#[cfg(test)]
pub(super) use queue::OPEN_LIMIT;
pub(super) use queue::OpenReply;
use queue::{Open, OpenResult};

use super::{ControlVersion, ProfileError, StoreFailure};
#[cfg(test)]
use std::{
    sync::mpsc::{self, SyncSender},
    time::Instant,
};
use std::{
    sync::{
        Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
enum Inbox {
    #[default]
    Idle,
    Ready(Vec<Open>),
    Closed(Option<StoreFailure>),
}

/// A single worker consumes up to sixteen queued opens and a coalesced
/// wakeup. Closing rejects new arrivals and disconnects every queued opener.
/// Track one weak reply per pending call so shutdown can interrupt callers
/// even while the worker is in the driver. Prune on admission and close.
#[derive(Default)]
pub(super) struct PlaybackWake {
    inbox: Mutex<Inbox>,
    changed: Condvar,
    recheck: AtomicBool,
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

    #[cfg(test)]
    pub(super) fn read_pending(&self) -> bool {
        self.waiters
            .lock()
            .expect("reply slots")
            .iter()
            .any(|reply| matches!(reply, Interrupt::Read(_)) && reply.pending())
    }

    #[cfg(test)]
    pub(super) fn is_closed(&self) -> bool {
        self.termination().is_some()
    }

    pub(super) fn termination(&self) -> Option<ProfileError> {
        match *self.inbox.lock().unwrap_or_else(PoisonError::into_inner) {
            Inbox::Idle | Inbox::Ready(_) => None,
            Inbox::Closed(reason) => {
                Some(reason.map_or(ProfileError::ReaderClosed, ProfileError::Storage))
            }
        }
    }

    pub(super) fn supersede(&self, current: ControlVersion, requested: ControlVersion) {
        // The caller read the task before taking the registration lock.
        // A delayed open must never revoke a newer reader's lease.
        if requested.get() > current.get() {
            self.close();
        }
    }

    // Every new request has a new group control version. A coordinator
    // rescan cannot schedule the same check twice, even after it commits.
    pub(super) fn request_recheck(&self) -> Result<(), ProfileError> {
        let mut inbox = self.inbox.lock().map_err(|_| ProfileError::Thread)?;
        if matches!(*inbox, Inbox::Closed(_)) {
            return Err(StoreFailure::Busy.into());
        }
        if !self.recheck.swap(true, Ordering::AcqRel) && matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Ready(Vec::new());
            self.changed.notify_one();
        }
        Ok(())
    }

    pub(super) fn rechecking(&self) -> bool {
        self.recheck.load(Ordering::Acquire)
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
        if let Some(reason) = self.termination() {
            reply.send(reason);
            return;
        }
        waiters.retain(Interrupt::pending);
        waiters.push(reply);
    }

    pub(super) fn take(&self, idle: bool, wait: Duration) -> Option<Vec<Open>> {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if idle && matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Closed(None);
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
            Inbox::Closed(_) => None,
        }
    }

    // An orderly source change and a damaged paused file both invalidate
    // the whole group, including detached replies held by other callers.
    pub(super) fn finish(&self, reason: StoreFailure) {
        self.stop(Some(reason));
    }

    pub(super) fn close(&self) {
        self.stop(None);
    }

    fn stop(&self, reason: Option<StoreFailure>) {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*inbox, Inbox::Closed(_)) {
            return;
        }
        let queued = std::mem::replace(&mut *inbox, Inbox::Closed(reason));
        self.changed.notify_one();
        drop(inbox);
        // Queued opens can own the last strong references to their channels.
        // Publish a handoff before dropping them. Ordinary close disconnects.
        if let (Some(cause), Inbox::Ready(opens)) = (reason, queued) {
            for open in opens {
                let _ = open.reply.try_send(Err(cause.into()));
            }
        }
        let mut waiters = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        for reply in waiters.drain(..) {
            reply.send(reason.map_or(ProfileError::ReaderClosed, ProfileError::Storage));
        }
    }
}
