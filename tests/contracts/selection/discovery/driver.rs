//! The fake writer enforces the same single-origin ingestion rule as the bridge.
use super::*;

impl NetworkDriver for Driver {
    fn network_capabilities(&self) -> Option<NetworkCapabilities> {
        Some(NetworkCapabilities::ALL)
    }
    fn apply_network(&self, _: &NetworkAction) {}
    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        if self.drift.get() {
            return NetworkInspection::Inconsistent;
        }
        let active = u32::from(self.connected.get());
        NetworkInspection::Observed(NetworkReadback {
            action: action.clone(),
            actual: action.settings(),
            listening: action.settings().capabilities().contains(Listen),
            dht_authorized: false,
            port_mapping: false,
            connections: NetworkConnections {
                tcp_out: active,
                ipv4: active,
                http_tracker: active,
                ..Default::default()
            },
        })
    }
    fn inhibit_network(&self, _: Binding) {
        self.inhibited.set(true);
    }
}

impl TrackerDriver for Driver {
    fn select_private_tracker(
        &self,
        action: &NetworkAction,
        slot: TrackerSlot,
    ) -> Result<(), TrackerError> {
        assert_eq!(action.context.privacy, SourcePrivacy::Private);
        if self
            .private_tracker
            .get()
            .is_some_and(|active| active != slot)
        {
            return Err(TrackerError::Forbidden);
        }
        self.private_tracker.set(Some(slot));
        Ok(())
    }

    fn private_tracker_failed(&self, action: &NetworkAction, slot: TrackerSlot) {
        assert_eq!(action.context.privacy, SourcePrivacy::Private);
        assert_eq!(self.private_tracker.get(), Some(slot));
        self.failed_site.set(Some(slot));
    }

    fn tracker_identity(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<TrackerIdentity, TrackerError> {
        assert_eq!(selection, choice(&[file(7)]).key());
        Ok(TrackerIdentity {
            families: if action.settings().capabilities().contains(Ipv6) {
                PeerFamilies::Dual
            } else {
                PeerFamilies::Ipv4
            },
            port: self.tracker_port.get(),
            proxy: action
                .settings()
                .capabilities()
                .contains(Proxy)
                .then(|| ProxyEndpoint::new(1080).expect("proxy")),
            info_hash: [1; 20],
            peer_id: [2; 20],
            key: 5,
            downloaded: 0,
            uploaded: 0,
            left: 3,
        })
    }
    fn connect_peers(
        &self,
        action: &NetworkAction,
        _: SelectionKey,
        origin: TrackerProtocol,
        peers: &[SocketAddr],
    ) -> Result<(), TrackerError> {
        let mut expected = vec!["8.8.8.8:6881".parse::<SocketAddr>().expect("global")];
        if action.settings().capabilities().contains(Ipv6) && origin == TrackerProtocol::Http {
            expected.push("[2606:4700:4700::1111]:6881".parse().expect("global IPv6"));
        }
        assert_eq!(peers, expected);
        self.peers.set(self.peers.get() + 1);
        Ok(())
    }
}
