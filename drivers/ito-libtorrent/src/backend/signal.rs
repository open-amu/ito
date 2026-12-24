//! A native disk request must reach the owner without a host pump. One
//! watcher thread per ready transfer turns each request into a raised flag
//! and an offered turn, and never blocks on the owner.

use super::{DriverError, Job, Owner, Result};
use ito_lt_sys::{DiskWaiter, NativeError, TorrentSession};
use ito_ports::files::ManagedWrite;
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

// The first repeat of an offer the owner has not yet taken.
const RETRY: Duration = Duration::from_micros(250);
// The longest wait between checks of the stop flag and of a raised flag.
const IDLE: Duration = Duration::from_millis(200);

/// Offer the owner an empty job without blocking the caller.
pub(super) trait Poke: Send + Sync {
    fn poke(&self);
}

// The rendezvous accepts only a waiting owner. Any other result is fine:
// a busy owner checks the flag after its current job.
impl<W: ManagedWrite> Poke for SyncSender<Job<W>> {
    fn poke(&self) {
        let _ = self.try_send(Box::new(|_: &mut Owner<W>| {}));
    }
}

pub(super) struct DiskSignal {
    pending: AtomicBool,
    // Weak, so a closed driver still disconnects the owner's channel.
    owner: Weak<dyn Poke>,
}

impl DiskSignal {
    pub(super) fn new<P: Poke + 'static>(owner: &Arc<P>) -> Arc<Self> {
        let owner: Weak<P> = Arc::downgrade(owner);
        let owner: Weak<dyn Poke> = owner;
        Arc::new(Self {
            pending: AtomicBool::new(false),
            owner,
        })
    }

    /// Raise the flag, then offer the owner a turn.
    pub(super) fn raise(&self) {
        self.pending.store(true, Ordering::Release);
        if let Some(owner) = self.owner.upgrade() {
            owner.poke();
        }
    }

    /// Consume a raised signal. Called only by the owner.
    pub(super) fn take(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }

    /// A signal raised after the owner's last check. The owner must not
    /// block on its channel while this holds.
    pub(super) fn raised(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }
}

/// Whether a watcher offers one transfer's disk requests to the owner.
pub(super) enum Watch {
    Unstarted,
    Running(Watcher),
    // Stopped with its session, or never started. Pumps alone advance it.
    Ended,
}

impl Watch {
    /// Start once. True only on the call that started the watcher, so the
    /// owner can drain requests published earlier without waiting for it.
    pub(super) fn start(
        &mut self,
        session: &TorrentSession,
        signal: &Arc<DiskSignal>,
    ) -> Result<bool> {
        match self {
            Self::Unstarted => {}
            Self::Running(_) | Self::Ended => return Ok(false),
        }
        *self = Self::Ended;
        let waiter = session.disk_waiter()?;
        *self = Self::Running(Watcher::spawn(waiter, Arc::clone(signal))?);
        Ok(true)
    }

    /// Join the watcher after its session has closed, which releases the
    /// native wait at once.
    pub(super) fn stop(&mut self) {
        match std::mem::replace(self, Self::Ended) {
            Self::Running(watcher) => watcher.close(),
            Self::Unstarted | Self::Ended => {}
        }
    }
}

/// The thread waiting on one session's disk. Owner: the transfer's [Watch].
/// Capacity: one blocked native wait. Cancellation: closing the session
/// releases the wait, and the stop flag ends the thread within [IDLE] even if
/// close failed. Release: [Watch::stop] joins it, Drop joins as a fallback.
pub(super) struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    fn spawn(waiter: DiskWaiter, signal: Arc<DiskSignal>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("ito-libtorrent-disk".into())
            .spawn(move || watch(waiter, &signal, &flag))
            // Without the thread, the "no pump needed" contract cannot hold.
            .map_err(|_| DriverError::Native)?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    fn close(mut self) {
        self.join();
    }

    fn join(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.join();
    }
}

// The owner checks the flag before it blocks, but an offer made in the
// instant between that check and the block is refused. So repeat an offer
// the owner has not taken, with growing patience while it stays busy.
fn watch(mut waiter: DiskWaiter, signal: &DiskSignal, stop: &AtomicBool) {
    let mut retry = RETRY;
    while !stop.load(Ordering::Acquire) {
        let patience = if signal.raised() { retry } else { IDLE };
        match waiter.wait(patience) {
            Ok(fresh) if fresh || signal.raised() => {
                retry = if fresh { RETRY } else { (retry * 2).min(IDLE) };
                signal.raise();
            }
            Ok(_) => retry = RETRY,
            Err(NativeError::Stale) => break,
            // Any other failure belongs to the session. The owner meets it
            // when it next polls.
            Err(
                NativeError::Version(_)
                | NativeError::Invalid
                | NativeError::Busy
                | NativeError::PieceRecheckRequired
                | NativeError::Failed
                | NativeError::Protocol,
            ) => {
                signal.raise();
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests;
