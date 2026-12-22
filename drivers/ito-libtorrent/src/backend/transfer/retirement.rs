//! A stop consumes the writer exactly once. Keep only its immutable closure
//! result and a possible gateway deletion, never a handle capable of writing.

use super::{DriverError, Live, ManagedWrite, Result, network::Ingress};
use std::{thread, time::Duration};

pub(in crate::backend) struct Retirement {
    cleanup: Option<Box<Ingress>>,
    result: Result<usize>,
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend) fn retire(mut self) -> Retirement {
        let stopped = self.discovery.stop();
        let cleanup = self.ingress.revoke();
        let joined = self.native.close().map_err(DriverError::from);
        let closed = self.disk.close().map_err(DriverError::Storage);
        let result = stopped.and(joined).and(closed).map(|_| self.lifetimes);
        match cleanup {
            Err(DriverError::Pending) => Retirement {
                cleanup: Some(Box::new(self.ingress)),
                result,
            },
            other => Retirement::complete(other.and(result)),
        }
    }
}

impl Retirement {
    pub(in crate::backend) fn complete(result: Result<usize>) -> Self {
        Self {
            cleanup: None,
            result,
        }
    }

    pub(in crate::backend) fn poll(&mut self) -> Option<Result<usize>> {
        if let Some(network) = self.cleanup.as_mut() {
            match network.revoke() {
                Err(DriverError::Pending) => return None,
                outcome => self.result = outcome.and(self.result),
            }
            self.cleanup = None;
        }
        Some(self.result)
    }

    // Only when joining an owner whose queue has closed. The gateway's
    // bounded deletion schedule still applies to both mappings in order.
    pub(in crate::backend) fn finish(mut self) -> Result<usize> {
        loop {
            if let Some(result) = self.poll() {
                return result;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
