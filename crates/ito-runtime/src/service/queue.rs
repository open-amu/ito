//! Transfer one reservation with the request and its response, even across threads.

use ito_ports::acceptance::{AcceptanceStore, Receipt, Request};

use super::Service;
use crate::{ServiceError, scheduler::Permit};

/// A bounded slot awaiting execution. The host may enqueue this handle
/// before spawning work. Dropping it cancels an unstarted command.
#[must_use]
pub struct Queued<'a, S> {
    service: &'a Service<S>,
    request: Request,
    permit: Permit,
}

/// A completed reply still charged to its original slot. A dropped reply
/// releases the slot without undoing acceptance. Query the original receipt.
#[must_use]
pub struct Reply {
    result: Result<Receipt, ServiceError>,
    _permit: Permit,
}

impl<'a, S: AcceptanceStore> Queued<'a, S> {
    pub(super) fn reserve(service: &'a Service<S>, request: Request) -> Result<Self, ServiceError> {
        let permit = service.scheduler.request(&request, 0)?;
        Ok(Self {
            service,
            request,
            permit,
        })
    }

    /// Run once. Admission to the scheduler does not grant authorization.
    /// A shutdown seal rejects unstarted work with Closed. Storage still
    /// rechecks the request and window at commit.
    pub fn run(self) -> Reply {
        Reply {
            result: self.service.accept(self.request),
            _permit: self.permit,
        }
    }
}

impl Reply {
    /// Borrow during a potentially slow handoff. Retain this reply until
    /// the transport finishes sending or the peer disconnects.
    pub fn result(&self) -> Result<Receipt, ServiceError> {
        self.result
    }
}
