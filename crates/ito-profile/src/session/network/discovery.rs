//! A tracker observation can remove only tracker protocols. Bind live
//! exchange evidence to the same writer and policy as the swarm sample.

use super::*;

fn is_tracker(cap: NetworkCapability) -> bool {
    use NetworkCapability::*;
    matches!(cap, HttpTracker | HttpsTracker | UdpTracker)
}

pub(crate) fn trackers(caps: NetworkCapabilities) -> bool {
    NetworkCapability::ALL
        .into_iter()
        .any(|cap| is_tracker(cap) && caps.contains(cap))
}

impl Route {
    pub(in crate::session) fn peers(
        &self,
        task: &Task,
        swarm: ito_libtorrent::SwarmStatus,
    ) -> crate::session::observation::Peers {
        let pex = self.started.filter(|&(version, intent)| {
            swarm.pex_peers != 0
                && task.control_version() == intent
                && matches!(self.current((version, intent)), Some((Review::Open, _)))
        });
        crate::session::observation::Peers {
            count: swarm.encrypted_peers.saturating_add(swarm.plaintext_peers),
            pex: pex.map(|(version, _)| version),
        }
    }

    pub(super) fn fact(
        &self,
        shared: &Shared,
        task: &Task,
        observation: &mut Observation,
    ) -> RouteFact {
        observation.network = None;
        observation.listening = Listening::Off;
        if shared.closing.load(Ordering::Acquire) {
            return RouteFact::Pending;
        }
        let Ok(policy) = shared.network.lock() else {
            return RouteFact::Pending;
        };
        let Some(current) = policy.clone() else {
            return RouteFact::Unconfirmed;
        };
        drop(policy);
        let policy = current.policy();
        let requested = policy.settings().capabilities();
        let (fact, context) = self.observed(
            (policy.network_version(), task.control_version()),
            requested,
        );
        if let Some(context) = context {
            let review = policy.evaluate(context);
            observation.network = Some(review);
            if requested.contains(NetworkCapability::Listen)
                && context.output_authorized
                && context.user.contains(NetworkCapability::Listen)
            {
                let caps = review.settings().capabilities();
                observation.listening = match self.listening {
                    Listening::Active { utp, .. }
                        if !matches!(fact, RouteFact::Active(_))
                            || !caps.contains(NetworkCapability::Listen)
                            || utp != caps.contains(NetworkCapability::Utp) =>
                    {
                        Listening::Off
                    }
                    state => state,
                };
            }
        }
        fact
    }

    pub(super) fn observed(
        &self,
        current: RouteVersion,
        requested: NetworkCapabilities,
    ) -> (RouteFact, Option<NetworkContext>) {
        let Some((review, mut context)) = self.current(current) else {
            return (RouteFact::Pending, None);
        };
        if review == Review::Waiting
            && context.output_authorized
            && context.user != NetworkCapabilities::NONE
        {
            return (RouteFact::Pending, None);
        }
        if review != Review::Open || !trackers(requested) {
            return (review.fact(None), Some(context));
        }
        let (source, result) = self.announcements.observation();
        // A route can own a share even without an authenticated
        // tracker. Narrow only the observation, never the grant.
        match source {
            Some(source) => {
                context.source = NetworkCapability::ALL
                    .into_iter()
                    .filter(|&cap| {
                        context.source.contains(cap) && (!is_tracker(cap) || source.contains(cap))
                    })
                    .collect();
            }
            None if result.is_none() => {
                // Keep the version until final delivery even when only a
                // port observation is available. No tracker is proven yet.
                let listening = requested.contains(NetworkCapability::Listen)
                    && self.listening != Listening::Off;
                if !listening
                    && ![NetworkCapability::Dht, NetworkCapability::Pex]
                        .into_iter()
                        .any(|cap| requested.contains(cap) && context.driver.contains(cap))
                {
                    return (review.fact(None), None);
                }
                return (
                    review.fact(Some(crate::announce::AnnounceResult::Authenticating)),
                    Some(context),
                );
            }
            // Keep the policy version with a locked-key report until
            // delivery. A missing key cannot prove a missing source.
            None => {}
        }
        (review.fact(result), Some(context))
    }
}

#[cfg(test)]
mod tests;
