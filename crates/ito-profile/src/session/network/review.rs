//! Only an open route can report active discovery. A verified closure
//! may wait for the writer even when the host permits transfer.

use crate::announce::AnnounceResult;
use ito_domain::NetworkSettings;
use ito_ports::network::NetworkHold;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RouteFact {
    Unconfirmed,
    Restricted,
    Pending,
    Active(Option<AnnounceResult>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Review {
    Open,
    Waiting,
    Restricted,
    // A refused activation needs another attempt even on the same version.
    QuotaExceeded,
}

impl Review {
    pub(super) fn deferred(hold: NetworkHold) -> Self {
        match hold {
            NetworkHold::Selection | NetworkHold::Control => Self::Waiting,
            NetworkHold::Cooldown(_)
            | NetworkHold::ListenerUnavailable(_)
            | NetworkHold::MappingUnavailable(_)
            | NetworkHold::ListenerCleanupFailed
            | NetworkHold::Unavailable
            | NetworkHold::Shutdown => Self::Restricted,
        }
    }

    pub(super) fn closed(authorised: bool, requested: NetworkSettings) -> Self {
        // When the writer is paused only the unconstrained policy can
        // tell us whether a different configuration would help.
        if authorised && requested == NetworkSettings::CLOSED {
            Self::Restricted
        } else {
            Self::Waiting
        }
    }

    pub(super) fn settled(self) -> bool {
        match self {
            Self::Open | Self::Restricted | Self::Waiting => true,
            Self::QuotaExceeded => false,
        }
    }

    pub(super) fn fact(self, result: Option<AnnounceResult>) -> RouteFact {
        match self {
            Self::Open => RouteFact::Active(result),
            Self::Waiting => RouteFact::Pending,
            Self::Restricted | Self::QuotaExceeded => RouteFact::Restricted,
        }
    }
}
