//! A paused recheck can wait on the original pins. Neither an owner
//! wakeup nor a new piece renews the choice's allowance for denied paths.

use super::{Effect, Instant, StoreFailure};
use crate::backend::audit::AuditRetry;

#[cfg(test)]
mod tests;

pub(in crate::backend::transfer) enum TicketPolicy {
    Ordinary,
    Pause,
    Recheck(RecheckTickets),
}

pub(in crate::backend::transfer) struct RecheckTickets {
    remaining: u8,
    wait: Option<(Reason, AuditRetry)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reason {
    Path,
    Audit,
    FreshRead,
}

impl TicketPolicy {
    pub(in crate::backend::transfer) fn begin_recheck(&mut self) {
        match self {
            Self::Recheck(_) => {}
            Self::Ordinary | Self::Pause => {
                // Seven uninterrupted delays from 10 to 640 ms.
                *self = Self::Recheck(RecheckTickets {
                    remaining: 7,
                    wait: None,
                });
            }
        }
    }

    pub(super) fn ready(&self, now: Instant) -> bool {
        match self {
            Self::Ordinary | Self::Pause => true,
            Self::Recheck(recheck) => recheck
                .wait
                .is_none_or(|(_, retry)| retry.next(now).is_some()),
        }
    }

    pub(super) fn completed(&mut self) {
        if let Self::Recheck(recheck) = self {
            recheck.wait = None;
        }
    }

    pub(super) fn defer(
        &mut self,
        effect: &Effect,
        cause: StoreFailure,
        audit: impl FnOnce() -> Result<(), StoreFailure>,
        lease_pending: impl FnOnce() -> bool,
    ) -> bool {
        match self {
            Self::Ordinary => false,
            Self::Pause => {
                matches!(effect, Effect::Flush)
                    && (matches!(
                        cause,
                        StoreFailure::Busy | StoreFailure::Unavailable | StoreFailure::OutputFull
                    ) || (cause == StoreFailure::Unauthorized && lease_pending()))
            }
            Self::Recheck(recheck) => recheck.defer(effect, cause, audit, lease_pending),
        }
    }
}

impl RecheckTickets {
    fn defer(
        &mut self,
        effect: &Effect,
        cause: StoreFailure,
        audit: impl FnOnce() -> Result<(), StoreFailure>,
        lease_pending: impl FnOnce() -> bool,
    ) -> bool {
        let reason = match (effect, cause) {
            (Effect::Read | Effect::Write | Effect::Flush, StoreFailure::Busy) => Reason::Audit,
            (Effect::Read | Effect::Write | Effect::Flush, StoreFailure::Unauthorized) => {
                if lease_pending() {
                    // A different root or lock cannot consume a member's
                    // retries. Only the original pins can finish this work.
                    Reason::Audit
                } else if matches!(effect, Effect::Flush) {
                    return false;
                } else {
                    let Some(left) = self.remaining.checked_sub(1) else {
                        return false;
                    };
                    self.remaining = left;
                    Reason::Path
                }
            }
            (Effect::Write | Effect::Flush, StoreFailure::Unavailable) => Reason::Audit,
            (Effect::Flush, StoreFailure::OutputFull) => Reason::Audit,
            // The root can return before this audit. A different
            // member may now be denied. Let one fresh read check the
            // contributing pins, without hiding a truncated file.
            (Effect::Read, StoreFailure::Unavailable) => match audit() {
                Err(StoreFailure::Unavailable | StoreFailure::Busy) => Reason::Audit,
                Err(StoreFailure::Unauthorized) if lease_pending() => Reason::Audit,
                Ok(()) | Err(StoreFailure::Unauthorized)
                    if !matches!(self.wait, Some((Reason::FreshRead, _))) =>
                {
                    Reason::FreshRead
                }
                Ok(()) | Err(_) => return false,
            },
            _ => return false,
        };
        let now = Instant::now();
        let retry = self
            .wait
            .filter(|(prior, _)| *prior == reason)
            .and_then(|(_, retry)| retry.next(now))
            .unwrap_or_else(|| AuditRetry::first(now));
        self.wait = Some((reason, retry));
        true
    }
}

// An explicit refusal cannot be reversed by an audit made after the
// directory returned. Only Unavailable can also mean a short read.
pub(super) fn refuse_upload(cause: StoreFailure, persists: impl FnOnce() -> bool) -> bool {
    matches!(cause, StoreFailure::Busy | StoreFailure::Unauthorized)
        || (cause == StoreFailure::Unavailable && !persists())
}
