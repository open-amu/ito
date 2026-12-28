//! A stop consumes the writer exactly once. Keep only its immutable closure
//! result and a possible gateway deletion, never a handle capable of writing.

use super::{DriverError, Live, ManagedWrite, Result, network::Ingress};
use crate::backend::listener::GatewayReceipt;
use ito_ports::{files::ClosedGroup, store::StoreFailure};
use std::{thread, time::Duration};

pub(in crate::backend) struct Retirement {
    cleanup: Cleanup,
    result: Result<usize>,
    audit: Result<ClosedGroup>,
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
    audit: Result<ClosedGroup>,
}

impl Sealed {
    pub(in crate::backend) fn group(self) -> Result<ClosedGroup> {
        self.gateway.confirm()?;
        self.audit
    }

    fn confirm(self) -> Result<()> {
        match self.group()? {
            ClosedGroup::Verified => Ok(()),
            ClosedGroup::MissingContainer => Err(DriverError::Storage(StoreFailure::Unauthorized)),
        }
    }

    // Only removal or an unsealed retirement can discard a failed
    // path check. Native closure and descriptor sync remain mandatory.
    pub(in crate::backend) fn confirm_stop(self) -> Result<()> {
        self.gateway.confirm()
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend) fn retire(mut self) -> Retirement {
        self.progress.close();
        let stopped = self.discovery.stop();
        let cleanup = self.ingress.retire();
        let joined = self.native.close().map_err(DriverError::from);
        // Closing released the watcher's wait, so this join is immediate.
        self.watch.stop();
        let audit = if self.disk.has_payloads() {
            self.disk.detach().map_err(DriverError::Storage)
        } else {
            Ok(())
        };
        let closed = self.disk.close().map_err(DriverError::Storage);
        let result = stopped.and(joined).and(closed).and(match audit {
            Ok(()) | Err(DriverError::Storage(StoreFailure::Unauthorized)) => Ok(self.lifetimes),
            Err(error) => Err(error),
        });
        let audit = match closed {
            Ok(ClosedGroup::Verified) => audit.map(|()| ClosedGroup::Verified),
            Ok(ClosedGroup::MissingContainer) | Err(_) => closed,
        };
        let cleanup = match cleanup {
            Err(DriverError::Pending) => Cleanup::Waiting(Box::new(self.ingress)),
            other => Cleanup::Done(other),
        };
        Retirement {
            cleanup,
            result,
            audit,
        }
    }
}

impl Retirement {
    pub(in crate::backend) fn complete(result: Result<(usize, ClosedGroup)>) -> Self {
        Self {
            cleanup: Cleanup::Done(Ok(GatewayReceipt::Cleared)),
            result: result.map(|(count, _)| count),
            audit: result.map(|(_, group)| group),
        }
    }

    pub(in crate::backend) fn poll(&mut self) -> Option<Result<Sealed>> {
        let receipt = match &mut self.cleanup {
            Cleanup::Waiting(network) => match network.retire() {
                Err(DriverError::Pending) => return None,
                outcome => outcome,
            },
            Cleanup::Done(receipt) => *receipt,
        };
        self.cleanup = Cleanup::Done(receipt);
        Some(self.result.and_then(|writers| {
            receipt.map(|gateway| Sealed {
                writers,
                gateway,
                audit: self.audit,
            })
        }))
    }

    // Only when joining an owner whose queue has closed. The gateway's
    // bounded deletion schedule still applies to both mappings in order.
    pub(in crate::backend) fn finish(mut self) -> Result<()> {
        loop {
            if let Some(result) = self.poll() {
                return result?.confirm();
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
