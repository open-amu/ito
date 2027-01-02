//! The host selects an authenticated slot, never an arbitrary URL or peer.
//! Authorization is checked on both sides of each external wait.

mod grant;
mod offer;
mod request;

use super::{Network, NetworkSnapshot};
use crate::{WorkerError, routing::resolve, scheduler::Due};
use grant::Grant;
use ito_domain::{AddressScope, Binding, SourcePrivacy};
use ito_ports::{
    acceptance::Scope,
    clock::MonotonicClock,
    network::{
        NetworkSessionStore, TrackerClient, TrackerDriver, TrackerError, TrackerEvent,
        TrackerProtocol,
    },
    session::DriverResolver,
    sources::{MAX_CIPHERTEXT_BYTES, MAX_SOURCES, MetadataStore},
};
use std::time::Duration;

// One sealed batch, one staged slot, bounded HTTP/UDP buffers and candidates.
const QUERY_BYTES: usize = MAX_SOURCES * MAX_CIPHERTEXT_BYTES + 256 * 1024;

pub use ito_ports::network::TrackerSlot;

/// A proposal only. Scope, live route, privacy and slot must all match.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackerTarget {
    /// Authenticated host authorization.
    pub scope: Scope,
    /// Exact active writer.
    pub binding: Binding,
    /// Which sealed endpoint to use.
    pub slot: TrackerSlot,
    /// No scheme change or fallback is allowed.
    pub protocol: TrackerProtocol,
}

/// No plaintext, peer addresses or remote diagnostics leave this call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnnounceProgress {
    /// Wait at least this long before the next regular announcement.
    Deferred(Duration),
    /// A replacement route has no connections and cannot request fresh
    /// peers yet. Check the current grant again after this delay.
    WaitingForInterval(Duration),
    /// A bounded response was processed under current authority.
    Sent {
        /// Wire event selected from this session's history.
        event: TrackerEvent,
        /// Distinct permitted candidates offered, not established connections.
        offered: usize,
        /// Minimum delay before a routine update.
        after: Duration,
    },
}

impl<S: NetworkSessionStore + MetadataStore, R: DriverResolver<Driver: TrackerDriver> + ?Sized>
    Network<'_, S, R>
{
    /// Run one bounded operation on a host worker. Pass stop only for a
    /// best-effort final notice *before* withdrawal. Never delay revocation
    /// waiting for this result. Private sites stay exclusive across slots.
    /// A switch cancels this attempt. Drive and verify a fresh route first.
    pub fn announce(
        &self,
        expected: &NetworkSnapshot,
        target: TrackerTarget,
        client: &dyn TrackerClient,
        clock: &dyn MonotonicClock,
        stop: bool,
    ) -> Result<AnnounceProgress, WorkerError> {
        let mut permit = self.scheduler.ordinary(QUERY_BYTES)?;
        let _admission = self.scheduler.begin_admission()?;
        let binding = target.binding;
        let grant = Grant::capture(self, expected, target)?;
        let (batch, ordinal) = grant.load(self.store)?;
        let private = grant.action.context.privacy == SourcePrivacy::Private;
        let mut attempt = match self.scheduler.tracker(
            clock,
            &grant.action,
            target.slot,
            client.tracker_key(),
            target.protocol,
            stop,
        )? {
            Due::Wait(delay) => return Ok(AnnounceProgress::Deferred(delay)),
            Due::Send(ticket) => ticket,
        };
        let driver = resolve(self.drivers, binding.attempt.execution.session)?;
        let (identity, connections) =
            grant.with_driver(self, driver, &mut permit, |connections| {
                let identity = driver.tracker_identity(&grant.action, grant.selection)?;
                if private
                    && let Err(error) = driver.select_private_tracker(&grant.action, target.slot)
                {
                    attempt.skip();
                    return Err(error);
                }
                Ok((identity, connections))
            })?;
        if client.is_cancelled() {
            attempt.skip();
            return Err(TrackerError::Cancelled.into());
        }
        let request = request::prepare(
            &grant.action,
            target.protocol,
            &identity,
            attempt.event(identity.left, stop),
        )?;
        if let Some(wait) = attempt.deferred(connections) {
            return Ok(wait);
        }
        attempt.start(identity.key);
        let current = || {
            let session = binding.attempt.execution.session;
            let Ok(_call) = permit.driver_turn(session.instance) else {
                return false;
            };
            permit.check_open().is_ok() && grant.current(self, driver).is_ok()
        };
        let reply = client
            .announce(batch.sources(), ordinal, &request, &current)
            .and_then(|reply| {
                if reply.interval == 0 {
                    return Err(TrackerError::Malformed);
                }
                Ok(reply)
            });
        let mut reply = match reply {
            Ok(reply) => reply,
            // A local slot or DNS answer is still pending. No wire
            // attempt started, so keep the existing station interval.
            Err(TrackerError::Busy) => {
                attempt.skip();
                return Err(TrackerError::Busy.into());
            }
            Err(mut error) => {
                // The driver and scheduler can report similar errors. Only
                // the authorized transport can establish a tracker failure.
                if !stop && ito_engine::network::tracker_failed(error) && !client.is_cancelled() {
                    if private {
                        grant.with_driver(self, driver, &mut permit, |_| {
                            if client.is_cancelled() {
                                return Err(TrackerError::Cancelled);
                            }
                            if matches!(error, TrackerError::Timeout | TrackerError::ConnectTimeout)
                                && !attempt.repeat_timeout(grant.action.sequence)
                            {
                                error = TrackerError::RouteUnavailable;
                            } else {
                                driver.private_tracker_failed(&grant.action, target.slot);
                            }
                            Ok(())
                        })?;
                    } else if !current() {
                        return Err(TrackerError::Cancelled.into());
                    }
                    if !client.is_cancelled() {
                        attempt.record(Err(error));
                    }
                }
                return Err(error.into());
            }
        };
        // Even a client that ignores num_want cannot increase the work
        // handed to the driver or turn success into an early retry.
        reply.peers.truncate(usize::from(request.num_want));
        let after = attempt.success(request.event, identity.left, &reply);
        if stop {
            reply.peers.clear();
        }
        reply
            .peers
            .retain(|peer| request.families.allows(*peer) && AddressScope::public_peer(*peer));
        reply.peers.sort_unstable();
        reply.peers.dedup();
        if reply.peers.is_empty() {
            grant.with_driver(self, driver, &mut permit, |_| Ok(()))?;
        } else {
            offer::offer(
                clock,
                || client.is_cancelled(),
                |connect| grant.with_driver(self, driver, &mut permit, |_| connect()),
                || {
                    driver.connect_peers(
                        &grant.action,
                        grant.selection,
                        target.protocol,
                        &reply.peers,
                    )
                },
            )?;
        }
        if !client.is_cancelled() {
            attempt.record(Ok(()));
        }
        Ok(AnnounceProgress::Sent {
            event: request.event,
            offered: reply.peers.len(),
            after,
        })
    }
}
