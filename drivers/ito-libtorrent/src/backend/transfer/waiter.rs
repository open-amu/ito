//! One coalesced hint per binding lets the host wait between inspections.
//! The owner never waits for the host and a hint grants no authority.

use super::{Binding, DriverError, Libtorrent, ManagedWrite, Result};
use crate::backend::attachment::Attachment;
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel},
    },
    time::Duration,
};

// The disk owner cannot see every libtorrent alert. Even an otherwise
// idle host must inspect periodically to observe the network and discovery.
const LIMIT: Duration = Duration::from_millis(25);

/// A host owns at most one waiter per binding, with room for one hint.
/// Once [Libtorrent::pump] reports a layout, register, pump immediately,
/// then pump after each notification or timeout. Reads, flushes, clears,
/// disk failures, transfer start, selection, pause changes and accepted
/// stats posts may prompt an observation, including during a pump.
/// Alerts and ordinary writes may need the next timeout. A hint proves
/// neither successful verification nor a change to a particular ticket.
///
/// Drop cancels the subscription. Another thread can stop the host loop
/// by setting its stop flag, checked around each bounded wait. Retirement
/// disconnects the receiver before joining the native worker. A waiter
/// retains no driver, writer or native handle.
///
/// ```
/// use ito_libtorrent::TransferWaiter;
/// fn retire(waiter: TransferWaiter) { drop(waiter); }
/// ```
/// ```compile_fail
/// use ito_libtorrent::TransferWaiter;
/// fn bypass(waiter: TransferWaiter) { drop(waiter.receiver); }
/// ```
pub struct TransferWaiter {
    receiver: Receiver<()>,
    active: Arc<AtomicBool>,
}

impl TransferWaiter {
    /// Block only this host thread for up to the smaller of the timeout
    /// and 25 ms, subject to scheduling delays. True consumes a pending hint.
    /// False means timeout. [DriverError::Closed] ends this binding's wait.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool> {
        let reply = self.receiver.recv_timeout(timeout.min(LIMIT));
        if !self.active.load(Ordering::Acquire) {
            return Err(DriverError::Closed);
        }
        match reply {
            Ok(()) => Ok(true),
            Err(RecvTimeoutError::Timeout) => Ok(false),
            Err(RecvTimeoutError::Disconnected) => Err(DriverError::Closed),
        }
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Register once on a ready transfer without advancing discovery.
    /// [DriverError::Pending] means a layout has yet to be installed or
    /// another host already owns the subscription.
    /// Call [Self::pump] immediately after registration to cover earlier work.
    pub fn transfer_waiter(&self, binding: Binding) -> Result<TransferWaiter> {
        self.call(move |owner| match owner.lifetime.attachment(binding)? {
            Attachment::Ready(live) => live.progress.subscribe(),
            Attachment::Discovery { .. } => Err(DriverError::Pending),
            Attachment::Failed(error) => Err(*error),
        })?
    }
}

/// Owned by one live transfer. There is no channel until a host registers.
/// Replacing a dropped waiter always allocates a fresh single-slot channel.
#[derive(Default)]
pub(super) struct Progress(Option<Subscription>);

struct Subscription {
    sender: SyncSender<()>,
    active: Weak<AtomicBool>,
}

impl Progress {
    fn subscribe(&mut self) -> Result<TransferWaiter> {
        if self
            .0
            .as_ref()
            .and_then(|slot| slot.active.upgrade())
            .is_some()
        {
            return Err(DriverError::Pending);
        }
        let (sender, receiver) = sync_channel(1);
        let active = Arc::new(AtomicBool::new(true));
        self.0 = Some(Subscription {
            sender,
            active: Arc::downgrade(&active),
        });
        Ok(TransferWaiter { receiver, active })
    }

    pub(super) fn notify(&mut self) {
        let Some(slot) = &self.0 else {
            return;
        };
        // Full already covers this event. Never drain on the producer side.
        match slot.sender.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => {}
            Err(TrySendError::Disconnected(())) => self.close(),
        }
    }

    pub(super) fn close(&mut self) {
        self.0 = None;
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Even a queued hint must not revive a retired binding.
        if let Some(active) = self.active.upgrade() {
            active.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests;
