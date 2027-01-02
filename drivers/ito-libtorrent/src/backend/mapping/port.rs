//! A sent request creates a cleanup obligation, even if its reply is
//! lost. Never infer successful deletion from an expired local timer.

use super::{
    exchange::{Exchange, Turn},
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
    Assigning(Request, Exchange),
    Active(Request, Leg),
    Renewing(Request, Exchange, Leg),
    Removing(Request, Exchange),
    Released,
    Unconfirmed,
}

impl Port {
    pub(super) fn active(&self) -> Option<Leg> {
        match self {
            Self::Active(_, leg) | Self::Renewing(_, _, leg) => Some(*leg),
            Self::New(_)
            | Self::Assigning(..)
            | Self::Removing(..)
            | Self::Released
            | Self::Unconfirmed => None,
        }
    }

    pub(super) fn priority(&self, now: Instant) -> Option<Priority> {
        match self {
            Self::Assigning(..) | Self::Renewing(..) => Some(Priority::Outstanding),
            Self::New(_) => Some(Priority::Start),
            Self::Active(_, leg) => (now >= leg.renew).then_some(Priority::Renew(leg.renew)),
            Self::Removing(..) | Self::Released | Self::Unconfirmed => None,
        }
    }

    pub(super) fn advance(
        &mut self,
        socket: &UdpSocket,
        gateway_clock: &mut GatewayClock,
        turn: &mut Turn,
    ) -> Result<(), ()> {
        match self {
            Self::New(request) => *self = Self::Assigning(*request, Exchange::new()),
            Self::Active(request, leg) => {
                *self = Self::Renewing(request.renew(leg.port), Exchange::new(), *leg);
            }
            Self::Assigning(..) | Self::Renewing(..) => {}
            Self::Removing(..) | Self::Released | Self::Unconfirmed => return Err(()),
        }
        let (Self::Assigning(request, operation) | Self::Renewing(request, operation, _)) = self
        else {
            return Err(());
        };
        if let Some((first, reply)) = operation.mapping(socket, turn, *request)? {
            let leg = gateway_clock.confirm(reply, first, turn.now).ok_or(())?;
            *self = Self::Active(*request, leg);
        }
        Ok(())
    }

    pub(super) fn deletion(&self) -> Option<Request> {
        match self {
            Self::New(_) | Self::Released | Self::Unconfirmed => None,
            Self::Assigning(_, exchange) if !exchange.sent() => None,
            Self::Assigning(request, _)
            | Self::Renewing(request, _, _)
            | Self::Removing(request, _)
            | Self::Active(request, _) => Some(request.delete()),
        }
    }

    pub(super) fn release(&mut self, socket: &UdpSocket, turn: &mut Turn) -> bool {
        if !matches!(self, Self::Removing(..)) {
            let Some(request) = self.deletion() else {
                return true;
            };
            *self = Self::Removing(request, Exchange::new());
        }
        if let Self::Removing(request, operation) = self {
            match operation.mapping(socket, turn, *request) {
                Ok(None) => return false,
                Ok(Some((_, Reply::Deleted))) => *self = Self::Released,
                Ok(Some(_)) | Err(()) => *self = Self::Unconfirmed,
            }
        }
        true
    }
}
