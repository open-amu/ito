//! A per-execution decision is an intersection of independent ceilings.
//! A missing proxy or output grant can close every path at once.

use super::{
    NetworkCapabilities, NetworkCapability, NetworkDenial, NetworkLimits, NetworkPolicy,
    NetworkSettings, NetworkVersion,
};

/// The strongest current source evidence. Metadata supersedes any prior
/// host declaration, so a private result always replaces a declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourcePrivacy {
    /// No public metadata or trusted public declaration is available.
    Unknown,
    /// The host vouches for the public source before metadata arrives.
    DeclaredPublic,
    /// Verified metadata establishes public distribution.
    Public,
    /// Only site discovery and site-authorized peers are eligible.
    /// Verified metadata permits a listener when site policy allows it.
    Private,
}

impl SourcePrivacy {
    fn allows_public_discovery(self) -> bool {
        matches!(self, Self::Public | Self::DeclaredPublic)
    }

    fn permits(self, feature: NetworkCapability) -> bool {
        use NetworkCapability::*;
        match feature {
            Dht => self.allows_public_discovery(),
            Listen => matches!(self, Self::Public | Self::Private),
            Pex | LocalDiscovery | WebSeed => self == Self::Public,
            OutboundTcp | Utp | PortMapping | HttpTracker | UdpTracker | HttpsTracker
            | LocalNetwork | Proxy | Ipv6 | PeerEncryption => true,
        }
    }
}

/// Facts for a single execution and network. Each capability set is a
/// ceiling. Only the host policy can request use of a proxy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkContext {
    /// Capabilities compiled into this build.
    pub build: NetworkCapabilities,
    /// Capabilities provided by the selected driver's actual version.
    pub driver: NetworkCapabilities,
    /// Currently verified capabilities, including live proxy availability.
    pub probe: NetworkCapabilities,
    /// Permitted paths from verified source evidence. Supply an empty set
    /// when no source is authorized. A bare info hash grants no route.
    pub source: NetworkCapabilities,
    /// Restrictions imposed by the user for this execution.
    pub user: NetworkCapabilities,
    /// Whether non-tracker discovery is safe for this source.
    pub privacy: SourcePrivacy,
    /// The host has verified output ownership for this execution.
    pub output_authorized: bool,
}

impl NetworkContext {
    fn denial(&self, feature: NetworkCapability) -> Option<NetworkDenial> {
        use NetworkDenial::*;
        if !self.privacy.permits(feature) {
            return Some(Privacy);
        }
        [
            (self.build, Build),
            (self.driver, Driver),
            (self.probe, Probe),
            (self.source, Source),
            (self.user, User),
        ]
        .into_iter()
        .find_map(|(ceiling, reason)| (!ceiling.contains(feature)).then_some(reason))
    }
}

/// Eligibility for one execution. Re-evaluate with fresh context after any
/// input changes. Only a physical readback can prove a setting took effect.
///
/// ```
/// use ito_domain::EffectiveNetwork;
/// fn check(snapshot: &EffectiveNetwork) { let _ = snapshot.settings(); }
/// ```
/// ```compile_fail
/// use ito_domain::EffectiveNetwork;
/// fn check(snapshot: &EffectiveNetwork) { let _ = snapshot.settings(); }
/// fn forge(snapshot: &mut EffectiveNetwork) { snapshot.denials.fill(None); }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectiveNetwork {
    network_version: NetworkVersion,
    privacy: SourcePrivacy,
    limits: Option<NetworkLimits>,
    denials: [Option<NetworkDenial>; NetworkCapability::ALL.len()],
}

impl NetworkPolicy {
    /// Explain each denied feature. Conditions close all requested paths,
    /// then source, build and execution constraints narrow the remaining set.
    pub fn evaluate(&self, context: NetworkContext) -> EffectiveNetwork {
        use NetworkCapability::Proxy;
        use NetworkDenial::{NotRequested, Output, ProxyUnavailable};

        let requested = self.settings().capabilities();
        let restriction = self
            .conditions()
            .restriction()
            .or_else(|| {
                self.settings()
                    .limits()
                    .is_some_and(|v| v.connections() == 0)
                    .then_some(NetworkDenial::Handles)
            })
            .or_else(|| (!context.output_authorized).then_some(Output))
            .or_else(|| {
                (requested.contains(Proxy) && context.denial(Proxy).is_some())
                    .then_some(ProxyUnavailable)
            });

        let mut decision = EffectiveNetwork {
            network_version: self.network_version(),
            privacy: context.privacy,
            limits: self
                .settings()
                .limits()
                .filter(|limits| limits.connections() != 0)
                .map(|limits| limits.for_session(self.budget_shares())),
            denials: [Some(NotRequested); NetworkCapability::ALL.len()],
        };
        for feature in NetworkCapability::ALL {
            if requested.contains(feature) {
                decision.denials[feature.slot()] = restriction.or_else(|| context.denial(feature));
            }
        }
        let allowed = decision.capabilities();
        for feature in NetworkCapability::ALL {
            if allowed.contains(feature) {
                decision.denials[feature.slot()] = allowed.prerequisite(feature);
            }
        }
        decision
    }

    /// Rebuild the previous connection ceiling and listener requirement.
    /// Keep stronger restrictions such as a missing source or user grant.
    pub fn evaluate_historical(&self, context: NetworkContext) -> EffectiveNetwork {
        use NetworkCapability::{Ipv6, Listen};
        // Durable ceiling through schema 16. Independent of current defaults.
        const PREVIOUS_READBACK: u32 = 16;
        let mut decision = self.evaluate(context);
        decision.limits = decision.limits.and_then(|prior| {
            NetworkLimits::new(
                Some(prior.connections().min(PREVIOUS_READBACK)),
                prior.download(),
                prior.upload(),
            )
        });
        if decision.denial(Ipv6).is_none() && decision.denial(Listen).is_some() {
            decision.denials[Ipv6.slot()] = Some(NetworkDenial::RequiresListen);
        }
        decision
    }
}

impl EffectiveNetwork {
    /// Intersect task intent with the already divided share. This preserves
    /// every denial and never opens a closed transport.
    pub fn limited_by(mut self, limits: super::TaskLimits) -> Self {
        self.limits = self.limits.map(|share| limits.constrain(share));
        self
    }

    /// Version of the host policy that supplied these permissions.
    pub const fn network_version(&self) -> NetworkVersion {
        self.network_version
    }

    /// One deterministic reason per excluded feature, or none if eligible.
    pub fn denial(&self, feature: NetworkCapability) -> Option<NetworkDenial> {
        self.denials[feature.slot()]
    }

    /// Explicit peers, including magnet `x.pe`, need public evidence and
    /// an authorized outbound peer transport. They share the DHT privacy
    /// threshold without requiring DHT itself. Validate each address separately.
    pub fn explicit_peer_denial(&self) -> Option<NetworkDenial> {
        use NetworkCapability::{OutboundTcp, Utp};
        use NetworkDenial::{NotRequested, Privacy, RequiresPeerTransport};

        if !self.privacy.allows_public_discovery() {
            return Some(Privacy);
        }
        match (self.denial(OutboundTcp), self.denial(Utp)) {
            (None, _) | (_, None) => None,
            (Some(NotRequested), Some(NotRequested)) => Some(RequiresPeerTransport),
            (Some(NotRequested), Some(reason)) | (Some(reason), _) => Some(reason),
        }
    }

    fn capabilities(&self) -> NetworkCapabilities {
        NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| self.denial(feature).is_none())
            .collect()
    }

    /// Complete eligible settings with no budget retained on an empty set.
    pub fn settings(&self) -> NetworkSettings {
        self.limits
            .and_then(|limits| NetworkSettings::new(self.capabilities(), limits))
            .unwrap_or(NetworkSettings::CLOSED)
    }
}
