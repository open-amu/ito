//! Each queued request keeps its own deadline and interrupt. Reclaim
//! abandoned opens before refusing a caller at capacity.

use super::{Inbox, Interrupt, PlaybackWake, ProfileError, StoreFailure};
use crate::playback::{PlaybackReader, ReaderFile, reader::Requests};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::Instant,
};

// Bound outstanding open requests separately from admitted reader leases.
pub(in crate::playback) const OPEN_LIMIT: usize = 16;

pub(super) type OpenResult = Result<Arc<Requests>, ProfileError>;

pub(in crate::playback) struct OpenReply {
    pub(in crate::playback) result: Receiver<OpenResult>,
    pub(in crate::playback) interrupt: Interrupt,
}

pub(in crate::playback) struct Open {
    pub(in crate::playback) file: ReaderFile,
    pub(in crate::playback) reply: Arc<SyncSender<OpenResult>>,
    deadline: Instant,
    cancelled: Option<Arc<AtomicBool>>,
}

impl Open {
    pub(in crate::playback) fn check(&self) -> Result<(), ProfileError> {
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

impl PlaybackWake {
    pub(in crate::playback) fn open(
        &self,
        file: ReaderFile,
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
}
