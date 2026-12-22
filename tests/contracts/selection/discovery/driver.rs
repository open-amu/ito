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
        NetworkInspection::Observed(NetworkReadback {
            action: action.clone(),
            actual: action.settings(),
            listening: action.settings().capabilities().contains(Listen),
            dht_running: false,
            port_mapping: false,
            connections: NetworkConnections::default(),
        })
    }
    fn inhibit_network(&self, _: Binding) {
        self.inhibited.set(true);
    }
}

impl TrackerDriver for Driver {
    fn tracker_identity(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<TrackerIdentity, TrackerError> {
        assert_eq!(selection, choice(&[file(7)]).key());
        Ok(TrackerIdentity {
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
        _: &NetworkAction,
        _: SelectionKey,
        origin: TrackerProtocol,
        peers: &[SocketAddrV4],
    ) -> Result<(), TrackerError> {
        assert_eq!(origin, TrackerProtocol::Http);
        assert_eq!(
            peers,
            &["8.8.8.8:6881".parse::<SocketAddrV4>().expect("global")]
        );
        self.peers.set(self.peers.get() + 1);
        Ok(())
    }
}
