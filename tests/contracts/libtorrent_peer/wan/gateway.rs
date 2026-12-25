//! Either listener can close before its NAT-PMP deletion is acknowledged.
//! The detached owner must still finish both deletions on the original socket.

#[path = "gateway/unconfirmed.rs"]
mod unconfirmed;

use super::*;
use ito_domain::NetworkCapability::{HttpTracker, Listen, OutboundTcp, PortMapping, Utp};
use ito_libtorrent::ListenerConfig;
use std::{
    net::{SocketAddr, UdpSocket},
    num::NonZeroU32,
    thread,
};

const LOCAL: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 1);
const GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 2);
const TCP: u8 = 2;
const UDP: u8 = 1;

struct Gateway {
    socket: UdpSocket,
    port: u16,
    external: u16,
    lifetime: u32,
    renewing: bool,
    client: Option<SocketAddr>,
}

fn listener(port: u16) -> ListenerConfig {
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let interface = index.trim().parse::<NonZeroU32>().expect("interface index");
    ListenerConfig::new(LOCAL, interface, port)
        .expect("listener")
        .with_mapping(GATEWAY)
        .expect("approved gateway")
}

pub(super) fn interrupt(cut: &cut::Cut) -> ! {
    let trial = cut.attach(|d| d.with_listener(listener(cut.port())).expect("register"));
    apply(
        &trial,
        true,
        [OutboundTcp, Listen, Utp, PortMapping, HttpTracker].into(),
    );
    trial.driver.start_transfer(&trial.task()).expect("start");
    let grant = cut::action(&trial);
    assert!(cut::read(&trial, &grant).port_mapping);
    let key = trial.task().confirmed_selection().expect("selection");
    let identity = trial
        .driver
        .tracker_identity(&grant, key)
        .expect("initial mapping");
    assert_eq!(identity.port, NonZeroU16::new(48003));
    cut.hold()
}

impl Gateway {
    fn bind() -> Self {
        let socket = UdpSocket::bind((GATEWAY, 5351)).expect("isolated gateway");
        socket
            .set_read_timeout(Some(Duration::from_secs(8)))
            .expect("deadline");
        let port = (0..16)
            .find_map(|_| {
                let tcp = TcpListener::bind((LOCAL, 0)).expect("isolated listener");
                let candidate = tcp.local_addr().expect("port").port();
                UdpSocket::bind((LOCAL, candidate))
                    .is_ok()
                    .then_some(candidate)
            })
            .expect("free TCP and UDP port");
        Self {
            socket,
            port,
            external: if port == 48001 { 48002 } else { 48001 },
            lifetime: 7200,
            renewing: false,
            client: None,
        }
    }

    fn exchange(&mut self, protocol: u8, delete: bool, accepted: bool) {
        let mut request = [0; 13];
        let (size, source) = self
            .socket
            .recv_from(&mut request)
            .expect("mapping request");
        assert_eq!(size, 12);
        assert_eq!(source.ip(), LOCAL);
        assert_eq!(*self.client.get_or_insert(source), source);
        assert_eq!(&request[..4], &[0, protocol, 0, 0]);
        assert_eq!(request[4..6], self.port.to_be_bytes());
        let proposed = if delete {
            0
        } else if self.renewing {
            self.external
        } else {
            self.port
        };
        let lifetime: u32 = if delete { 0 } else { 7200 };
        assert_eq!(request[6..8], proposed.to_be_bytes());
        assert_eq!(request[8..12], lifetime.to_be_bytes());
        let mut response = [0; 16];
        response[1] = 128 + protocol;
        response[3] = u8::from(!accepted);
        response[4..8].copy_from_slice(&100u32.to_be_bytes());
        response[8..10].copy_from_slice(&self.port.to_be_bytes());
        if !delete {
            response[10..12].copy_from_slice(&self.external.to_be_bytes());
            response[12..].copy_from_slice(&self.lifetime.to_be_bytes());
        }
        self.socket
            .send_to(&response, source)
            .expect("mapping response");
    }

    fn open(&mut self, storage: &Profile, id: ito_domain::TaskId) -> Trial<()> {
        let t = profile::attach_with(
            &storage.database.path(),
            storage._workspace.path(),
            id,
            |driver| driver.with_listener(listener(self.port)).expect("enroll"),
        );
        self.map(t)
    }

    fn remap(&mut self, storage: &Profile, task_id: ito_domain::TaskId) -> Trial<()> {
        let port = self.port;
        let next = self.external;
        self.external = 48003;
        thread::scope(|scope| {
            scope.spawn(|| {
                self.exchange(TCP, false, true);
                self.exchange(UDP, false, true);
            });
            cut::kill(storage, task_id, "gateway", port);
        });
        // The gateway still remembers a live lease. A replacement must
        // request both protocols and use the newly returned external port.
        self.client = None;
        self.external = next;
        let trial = profile::restart_route(storage, task_id, |driver| {
            driver
                .with_listener(listener(port))
                .expect("approve listener")
        });
        assert!(TcpListener::bind((LOCAL, port)).is_ok());
        assert!(UdpSocket::bind((LOCAL, port)).is_ok());
        self.map(trial)
    }

    fn map(&mut self, t: Trial<()>) -> Trial<()> {
        let caps = [OutboundTcp, Listen, Utp, PortMapping, HttpTracker].into();
        thread::scope(|scope| {
            scope.spawn(|| {
                self.exchange(TCP, false, true);
                self.exchange(UDP, false, true);
            });
            apply(&t, true, caps);
        });
        t.driver.start_transfer(&t.task()).expect("start");
        let action = t
            .host
            .store
            .network_status(t.host.history, t.binding)
            .expect("status")
            .latest
            .expect("published mapping")
            .action;
        let key = t.task().confirmed_selection().expect("selection");
        let identity = t
            .driver
            .tracker_identity(&action, key)
            .expect("mapped identity");
        assert_eq!(identity.port, NonZeroU16::new(self.external));
        t
    }
}

#[test]
fn isolated_wan_remove_preserves_the_stop_until_both_mapping_deletions_arrive() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let mut gateway = Gateway::bind();
    let (storage, id) = profile::create(&[]);
    let trial = gateway.remap(&storage, id);
    let remove = trial.client.remove(99, id, trial.task().control_version());
    trial.host.service.submit(remove).expect("remove");
    let files = trial.host.files(&trial.root);
    let controls = trial.host.controls(&trial.driver);
    let pending = || {
        assert!(matches!(
            controls.drive(trial.binding),
            Ok(Progress::Uncertain | Progress::Stopping)
        ));
        assert_eq!(files.release(id), Ok(false));
    };
    pending();
    // Neither an unanswered router nor a lost stop reply can keep writing.
    assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Closed));
    let _tcp = TcpListener::bind((LOCAL, gateway.port)).expect("TCP listener retired");
    let _udp = UdpSocket::bind((LOCAL, gateway.port)).expect("UDP listener retired");
    gateway.exchange(TCP, true, true);
    pending();
    gateway.exchange(UDP, true, true);
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(files.release(id), Ok(true));
    trial.driver.close().expect("join");
    eprintln!("ITO_LINK mapping_stop=passed");
}

#[test]
fn isolated_wan_quiet_owner_renews_both_mappings_without_any_host_poll() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let mut gateway = Gateway::bind();
    gateway.lifetime = 2;
    let (storage, id) = profile::create(&[]);
    let trial = gateway.open(&storage, id);
    // Only the gateway operates between publication and the second
    // renewal. No network status, pump, control or tracker call is made.
    gateway.renewing = true;
    for lifetime in [2, 7200] {
        gateway.lifetime = lifetime;
        gateway.exchange(TCP, false, true);
        gateway.exchange(UDP, false, true);
    }
    thread::scope(|scope| {
        scope.spawn(|| {
            gateway.exchange(TCP, true, true);
            gateway.exchange(UDP, true, true);
        });
        trial.driver.close().expect("finish the renewed lease");
    });
    eprintln!("ITO_LINK mapping_renew=passed");
}

#[test]
fn isolated_wan_owner_join_observes_both_deletions_and_reports_unconfirmed_cleanup() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    for accepted in [true, false] {
        let mut gateway = Gateway::bind();
        let (storage, id) = profile::create(&[]);
        let trial = gateway.open(&storage, id);
        let joined = thread::scope(|scope| {
            scope.spawn(|| {
                gateway.exchange(TCP, true, accepted);
                gateway.exchange(UDP, true, true);
            });
            trial.driver.close()
        });
        assert_eq!(
            joined,
            if accepted {
                Ok(())
            } else {
                Err(DriverError::Native)
            }
        );
    }
    eprintln!("ITO_LINK mapping_close=passed");
}
