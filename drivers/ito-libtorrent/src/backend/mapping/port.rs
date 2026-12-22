//! A sent request creates a cleanup obligation, even if its reply is
//! lost. Never infer successful deletion from an expired local timer.

use super::{
    exchange::Exchange,
    lifetime::{GatewayClock, Leg},
    packet::{Reply, Request},
};
use std::{net::UdpSocket, time::Instant};

/// Keep all exchanges serialized. A short renewal interval must not keep
/// the other protocol from ever starting or meeting an earlier deadline.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Priority {
    Outstanding,
    Start,
    Renew(Instant),
}

pub(super) enum Port {
    New(Request),
    Assigning(Exchange),
    Active(Request, Leg),
    Renewing(Exchange, Leg),
    Removing(Exchange),
    Released,
    Unconfirmed,
}

impl Port {
    pub(super) fn active(&self) -> Option<Leg> {
        match self {
            Self::Active(_, leg) | Self::Renewing(_, leg) => Some(*leg),
            Self::New(_)
            | Self::Assigning(_)
            | Self::Removing(_)
            | Self::Released
            | Self::Unconfirmed => None,
        }
    }

    pub(super) fn priority(&self, now: Instant) -> Option<Priority> {
        match self {
            Self::Assigning(_) | Self::Renewing(_, _) => Some(Priority::Outstanding),
            Self::New(_) => Some(Priority::Start),
            Self::Active(_, leg) => (now >= leg.renew).then_some(Priority::Renew(leg.renew)),
            Self::Removing(_) | Self::Released | Self::Unconfirmed => None,
        }
    }

    pub(super) fn advance(
        &mut self,
        socket: &UdpSocket,
        gateway_clock: &mut GatewayClock,
        now: Instant,
    ) -> Result<(), ()> {
        match self {
            Self::New(request) => *self = Self::Assigning(Exchange::new(*request)),
            Self::Active(request, leg) => {
                *self = Self::Renewing(Exchange::new(request.renew(leg.port)), *leg);
            }
            Self::Assigning(_) | Self::Renewing(_, _) => {}
            Self::Removing(_) | Self::Released | Self::Unconfirmed => return Err(()),
        }
        let (Self::Assigning(operation) | Self::Renewing(operation, _)) = self else {
            return Err(());
        };
        if let Some((first, reply)) = operation.poll(socket, now)? {
            let leg = gateway_clock.confirm(reply, first, now).ok_or(())?;
            *self = Self::Active(operation.request, leg);
        }
        Ok(())
    }

    pub(super) fn deletion(&self) -> Option<Request> {
        match self {
            Self::New(_) | Self::Released | Self::Unconfirmed => None,
            Self::Assigning(exchange) if !exchange.sent() => None,
            Self::Assigning(exchange) | Self::Renewing(exchange, _) | Self::Removing(exchange) => {
                Some(exchange.request.delete())
            }
            Self::Active(request, _) => Some(request.delete()),
        }
    }

    pub(super) fn release(&mut self, socket: &UdpSocket, now: Instant) -> bool {
        if !matches!(self, Self::Removing(_)) {
            let Some(request) = self.deletion() else {
                return true;
            };
            *self = Self::Removing(Exchange::new(request));
        }
        if let Self::Removing(operation) = self {
            match operation.poll(socket, now) {
                Ok(None) => return false,
                Ok(Some((_, Reply::Deleted))) => *self = Self::Released,
                Ok(Some(_)) | Err(()) => *self = Self::Unconfirmed,
            }
        }
        true
    }
}
