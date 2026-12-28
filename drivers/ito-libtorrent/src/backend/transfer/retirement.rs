//! Join the native writer once. Retain its pins only for a pending final
//! audit. A later poll cannot restart a transfer or repeat a completed close.

use super::{DriverError, Live, ManagedWrite, Result, network::Ingress};
use crate::backend::listener::GatewayReceipt;
use ito_ports::{
    files::{ClosedGroup, GroupClosure},
    store::StoreFailure,
};
use std::{
    thread,
    time::{Duration, Instant},
};

pub(in crate::backend) struct Retirement<W> {
    cleanup: Cleanup,
    audit: Audit<W>,
}

// The stop queue may be polled much faster than a displaced root
// returns. Pace file work independently of gateway cleanup.
enum Audit<W> {
    Waiting {
        count: usize,
        writer: W,
        since: Instant,
        delay: Duration,
    },
    Done(Result<(usize, ClosedGroup)>),
}

enum Cleanup {
    Waiting(Box<Ingress>),
    Done(Result<GatewayReceipt>),
}

/// A user removal needs the exact sealed writer count. Joining the
/// owner or claiming clean shutdown additionally needs gateway proof.
#[derive(Clone, Copy)]
pub(in crate::backend) struct Sealed {
    pub(in crate::backend) writers: usize,
    gateway: GatewayReceipt,
    group: ClosedGroup,
}

impl Sealed {
    pub(in crate::backend) fn group(self) -> Result<ClosedGroup> {
        self.gateway.confirm()?;
        Ok(self.group)
    }

    fn confirm(self) -> Result<()> {
        match self.group()? {
            ClosedGroup::Verified => Ok(()),
            ClosedGroup::MissingContainer
            | ClosedGroup::MissingMember
            | ClosedGroup::ChangedPaths => Err(DriverError::Storage(StoreFailure::Unauthorized)),
        }
    }

    // Only removal or an unsealed retirement may accept missing or changed names.
    // Native closure and descriptor sync remain mandatory.
    pub(in crate::backend) fn confirm_stop(self) -> Result<()> {
        self.gateway.confirm()
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend) fn retire(mut self) -> Retirement<W> {
        self.progress.close();
        let stopped = self.discovery.stop();
        let cleanup = self.ingress.retire();
        let joined = self.native.close().map_err(DriverError::from);
        // Closing released the watcher's wait, so this join is immediate.
        self.watch.stop();
        let closed = self.disk.try_close().map_err(DriverError::Storage);
        let result = stopped
            .and(joined)
            .and(closed)
            .map(|group| (self.lifetimes, group));
        let cleanup = match cleanup {
            Err(DriverError::Pending) => Cleanup::Waiting(Box::new(self.ingress)),
            other => Cleanup::Done(other),
        };
        Retirement::new(cleanup, result)
    }
}

impl<W: ManagedWrite> Retirement<W> {
    pub(in crate::backend) fn complete(result: Result<(usize, GroupClosure<W>)>) -> Self {
        Self::new(Cleanup::Done(Ok(GatewayReceipt::Cleared)), result)
    }

    fn new(cleanup: Cleanup, result: Result<(usize, GroupClosure<W>)>) -> Self {
        Self {
            cleanup,
            audit: Audit::new(result, Duration::from_millis(10), Instant::now()),
        }
    }

    pub(in crate::backend) fn poll(&mut self) -> Option<Result<Sealed>> {
        self.audit.poll(Instant::now(), W::try_close_for_retirement);
        let receipt = match &mut self.cleanup {
            Cleanup::Waiting(network) => match network.retire() {
                Err(DriverError::Pending) => return None,
                outcome => outcome,
            },
            Cleanup::Done(receipt) => *receipt,
        };
        self.cleanup = Cleanup::Done(receipt);
        let Audit::Done(result) = self.audit else {
            return None;
        };
        Some(result.and_then(|(writers, group)| {
            receipt.map(|gateway| Sealed {
                writers,
                gateway,
                group,
            })
        }))
    }

    // Only when joining an owner whose queue has closed. The gateway's
    // bounded deletion schedule still applies to both mappings in order.
    pub(in crate::backend) fn finish(mut self) -> Result<()> {
        // Nobody will poll again. Make one consuming attempt even if
        // backoff is active. Abandoning the pins cannot attest closure.
        if let Audit::Waiting { count, writer, .. } = self.audit {
            self.audit = Audit::Done(
                writer
                    .close_for_retirement()
                    .map(|group| (count, group))
                    .map_err(DriverError::Storage),
            );
        }
        loop {
            if let Some(result) = self.poll() {
                return result?.confirm();
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl<W> Audit<W> {
    fn new(result: Result<(usize, GroupClosure<W>)>, delay: Duration, since: Instant) -> Self {
        match result {
            Ok((count, GroupClosure::Pending(writer))) => Self::Waiting {
                count,
                writer,
                since,
                delay,
            },
            Ok((count, GroupClosure::Closed(group))) => Self::Done(Ok((count, group))),
            Err(error) => Self::Done(Err(error)),
        }
    }

    fn poll(
        &mut self,
        now: Instant,
        close: impl FnOnce(W) -> std::result::Result<GroupClosure<W>, StoreFailure>,
    ) {
        let Self::Waiting { since, delay, .. } = self else {
            return;
        };
        if now.saturating_duration_since(*since) < *delay {
            return;
        }
        let previous = std::mem::replace(self, Self::Done(Err(DriverError::Closed)));
        if let Self::Waiting {
            count,
            writer,
            delay,
            ..
        } = previous
        {
            let result = close(writer)
                .map(|group| (count, group))
                .map_err(DriverError::Storage);
            *self = Self::new(
                result,
                delay.saturating_mul(2).min(Duration::from_secs(1)),
                now,
            );
        }
    }
}

#[cfg(test)]
mod tests;
