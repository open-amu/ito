//! Opening the first reader and retiring the last share one lock so an
//! accepted request cannot be stranded between playback workers.

use super::{
    ControlVersion, FileId, PlaybackReader, ProfileError, StoreFailure, reader::ReadReply,
};
use std::{
    sync::{
        Condvar, Mutex, PoisonError, Weak,
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};

// Bound outstanding open requests separately from admitted reader leases.
pub(super) const OPEN_LIMIT: usize = 16;

pub(super) type OpenReply = Receiver<Result<PlaybackReader, ProfileError>>;

pub(super) struct Open {
    pub(super) file: FileId,
    pub(super) reply: SyncSender<Result<PlaybackReader, ProfileError>>,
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
/// Track one weak reply per pending read so shutdown can interrupt callers
/// even while the worker is in the driver. Prune on admission and close.
#[derive(Default)]
pub(super) struct PlaybackWake {
    inbox: Mutex<Inbox>,
    changed: Condvar,
    reads: Mutex<Vec<Weak<ReadReply>>>,
}

impl PlaybackWake {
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

    pub(super) fn open(&self, file: FileId) -> Result<OpenReply, ProfileError> {
        let mut inbox = self.inbox.lock().map_err(|_| ProfileError::Thread)?;
        if matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Ready(Vec::new());
        }
        let Inbox::Ready(opens) = &mut *inbox else {
            // The old worker is retiring. Retry once its join is visible.
            return Err(StoreFailure::Busy.into());
        };
        if opens.len() == OPEN_LIMIT {
            return Err(StoreFailure::Busy.into());
        }
        let (reply, waiter) = mpsc::sync_channel(1);
        opens.push(Open { file, reply });
        self.changed.notify_one();
        Ok(waiter)
    }

    pub(super) fn notify(&self) {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*inbox, Inbox::Idle) {
            *inbox = Inbox::Ready(Vec::new());
            self.changed.notify_one();
        }
    }

    pub(super) fn read(&self, reply: Weak<ReadReply>) {
        let mut reads = self.reads.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_closed() {
            interrupt(reply);
            return;
        }
        reads.retain(|pending| pending.strong_count() != 0);
        reads.push(reply);
        drop(reads);
        self.notify();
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
        let mut reads = self.reads.lock().unwrap_or_else(PoisonError::into_inner);
        for reply in reads.drain(..) {
            interrupt(reply);
        }
    }
}

fn interrupt(reply: Weak<ReadReply>) {
    if let Some(reply) = reply.upgrade() {
        let _ = reply.try_send(Err(ProfileError::ReaderClosed));
    }
}
