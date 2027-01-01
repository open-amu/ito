//! One real connection per isolated download. Inspect the direction,
//! transport, family and discovery evidence before allowing the first block.

#[path = "inbound/pending.rs"]
mod pending;
#[path = "inbound/replacement.rs"]
mod replacement;

use super::*;
use ito_domain::NetworkCapability::{Ipv6, Listen, LocalDiscovery, LocalNetwork, OutboundTcp, Utp};
use ito_libtorrent::ListenerConfig;
use ito_ports::network::NetworkConnections;
use std::{
    io::{Read, Write},
    net::UdpSocket,
    num::NonZeroU32,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, TryRecvError},
    thread,
};

const LOCAL: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 1);
const NEAR: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 2);
use super::peer::{LOCAL6, NEAR6};
// Only the fixture may choose an ephemeral port. All four addresses must
// already belong to this namespace, even when testing a single family.
pub(super) fn port() -> u16 {
    assert!(TcpListener::bind((NEAR, 0)).is_ok());
    assert!(TcpListener::bind((NEAR6, 0)).is_ok());
    for _ in 0..16 {
        let socket = TcpListener::bind((LOCAL, 0)).expect("isolated local IPv4");
        let port = socket.local_addr().expect("listener").port();
        if TcpListener::bind((LOCAL6, port)).is_ok()
            && TcpListener::bind((NEAR, port)).is_ok()
            && UdpSocket::bind((NEAR, port)).is_ok()
            && UdpSocket::bind((LOCAL, port)).is_ok()
            && UdpSocket::bind((LOCAL6, port)).is_ok()
        {
            return port;
        }
    }
    panic!("no isolated dual-stack port")
}

struct Seed(Child);

impl Drop for Seed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Seed {
    fn connect(trial: &Trial<()>, port: u16, mode: &str, advertised: u16) -> Self {
        let script = concat!(
            include_str!("inbound/utp.py"),
            "\n",
            include_str!("inbound/seed.py")
        );
        let mut seed = Self(
            Command::new("python3")
                .args([
                    "-I",
                    "-B",
                    "-c",
                    script,
                    mode,
                    &port.to_string(),
                    &advertised.to_string(),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("start isolated seed"),
        );
        let mut ready = seed.0.stdout.take().expect("handshake signal");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut signal = [0];
            if ready.read_exact(&mut signal).is_ok() {
                let _ = tx.send(signal);
            }
        });
        poll("inbound handshake", || {
            trial.driver.pump(trial.binding).expect("drive connection");
            match rx.try_recv() {
                Ok(signal) => {
                    assert_eq!(signal, *b"H");
                    Some(())
                }
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => panic!("no isolated handshake"),
            }
        });
        seed
    }

    fn deliver(mut self, trial: &Trial<()>, label: &str) {
        self.0
            .stdin
            .take()
            .expect("gate")
            .write_all(b"S")
            .expect("start");
        poll(label, || {
            trial.driver.pump(trial.binding).expect("drive transfer");
            self.0
                .try_wait()
                .expect("seed status")
                .map(|status| assert!(status.success()))
        });
    }

    fn transfer(self, trial: &Trial<()>) {
        self.deliver(trial, "sixteen block requests");
        transfer::wait_for_pieces(trial, 0..16);
        assert_eq!(
            std::fs::read(&layout::payloads(&trial.directory, 1)[0]).expect("payload"),
            peer::payload()
        );
    }
}

fn inspect(trial: &Trial<()>, listening: bool, expected: NetworkConnections) {
    let action = trial
        .host
        .store
        .network_status(trial.host.history, trial.binding)
        .expect("status")
        .latest
        .expect("grant")
        .action;
    let NetworkInspection::Observed(live) = trial.driver.inspect_network(&action) else {
        panic!("no physical network observation")
    };
    assert!(live.matches(&action));
    assert_eq!(live.listening, listening);
    assert_eq!(live.connections, expected);
}

fn permissions(mode: &str) -> NetworkCapabilities {
    match mode {
        "tcp4" | "prefix4" => [OutboundTcp, Listen, LocalNetwork].into(),
        "tcp6" => [OutboundTcp, Listen, LocalNetwork, Ipv6].into(),
        "private6" | "tail6" => [OutboundTcp, Listen, Ipv6].into(),
        "utp4" => [OutboundTcp, Listen, LocalNetwork, Utp].into(),
        "utp6" => [OutboundTcp, Listen, LocalNetwork, Utp, Ipv6].into(),
        "local" => [OutboundTcp, Listen, LocalNetwork, LocalDiscovery].into(),
        "utp_local" => [OutboundTcp, Listen, LocalNetwork, LocalDiscovery, Utp].into(),
        _ => panic!("unknown isolated mode"),
    }
}

fn listener(port: u16, mode: &str) -> ListenerConfig {
    let index = std::fs::read_to_string("/sys/class/net/lo/ifindex").expect("isolated link");
    let interface = index.trim().parse::<NonZeroU32>().expect("interface index");
    if matches!(mode, "private6" | "tail6") {
        return ListenerConfig::new_ipv6(LOCAL6, interface, port).expect("private listener");
    }
    let mut config = ListenerConfig::new(LOCAL, interface, port)
        .expect("transfer socket")
        .with_local_discovery(24)
        .expect("private subnet");
    if permissions(mode).contains(Ipv6) {
        config = config.with_ipv6(LOCAL6).expect("second interface");
    }
    config
}

fn connect(trial: &Trial<()>, port: u16, mode: &str, advertised: u16) -> Seed {
    let caps = permissions(mode);
    apply(trial, true, caps);
    inspect(trial, true, NetworkConnections::default());
    trial
        .driver
        .start_transfer(&trial.task())
        .expect("transfer");
    let seed = Seed::connect(trial, port, mode, advertised);
    let discovered = caps.contains(LocalDiscovery);
    let utp = caps.contains(Utp);
    let ipv6 = caps.contains(Ipv6);
    inspect(
        trial,
        true,
        NetworkConnections {
            tcp_in: u32::from(!utp && !discovered),
            tcp_out: u32::from(discovered && !utp),
            utp_out: u32::from(discovered && utp),
            utp_in: u32::from(utp && !discovered),
            inbound: u32::from(!discovered),
            ipv4: u32::from(!ipv6),
            ipv6: u32::from(ipv6),
            local_network: u32::from(!ipv6),
            local_discovery: u32::from(discovered),
            ..NetworkConnections::default()
        },
    );
    seed
}

pub(super) fn interrupt(cut: &cut::Cut, mode: &str) -> ! {
    let port = cut.port();
    let config = listener(port, mode);
    let register = if mode == "private6" {
        profile::site
    } else {
        profile::driver
    };
    let trial = cut.register(register, |d| d.with_listener(config).expect("enroll"));
    // Reap the peer after observing its handshake. The listener and any
    // multicast membership still belong to the engine at process death.
    drop(connect(&trial, port, mode, port));
    cut.hold()
}

fn download(mode: &str) {
    let port = port();
    let caps = permissions(mode);
    let ipv6 = caps.contains(Ipv6);
    let discovered = caps.contains(LocalDiscovery);
    let (storage, task) = if mode == "private6" {
        profile::create_with_metainfo(&[], peer::private())
    } else {
        profile::create(&[])
    };
    cut::kill(&storage, task, mode, port);
    // Reserve both transports at the old advertised peer address. A stale
    // attempt must be observable even if the engine immediately disconnects.
    let previous = discovered.then(|| {
        let tcp = TcpListener::bind((NEAR, port)).expect("former peer TCP");
        let udp = UdpSocket::bind((NEAR, port)).expect("former peer UDP");
        tcp.set_nonblocking(true).expect("inspect TCP");
        udp.set_nonblocking(true).expect("inspect UDP");
        (tcp, udp)
    });
    let config = listener(port, mode);
    let register = if mode == "private6" {
        profile::site
    } else {
        profile::driver
    };
    let trial = profile::replace(
        &storage,
        task,
        register,
        |d| d.with_listener(config).expect("enroll"),
        0,
    );
    if mode != "private6" {
        assert!(TcpListener::bind((LOCAL, port)).is_ok());
        assert!(UdpSocket::bind((LOCAL, port)).is_ok());
    }
    if ipv6 {
        assert!(TcpListener::bind((LOCAL6, port)).is_ok());
        assert!(UdpSocket::bind((LOCAL6, port)).is_ok());
    }
    if discovered {
        assert!(UdpSocket::bind(("239.192.152.143", 6771)).is_ok());
    }
    connect(&trial, port, mode, 0).transfer(&trial);
    if let Some((tcp, udp)) = previous {
        let blocked = std::io::ErrorKind::WouldBlock;
        assert_eq!(tcp.accept().expect_err("old peer").kind(), blocked);
        assert_eq!(
            udp.recv_from(&mut [0; 1]).expect_err("old peer").kind(),
            blocked
        );
    }
    apply(&trial, false, caps);
    inspect(&trial, false, NetworkConnections::default());
    assert!(UdpSocket::bind((LOCAL, port)).is_ok());
    if ipv6 {
        assert!(UdpSocket::bind((LOCAL6, port)).is_ok());
    }
    if discovered {
        let _vacant = UdpSocket::bind(("239.192.152.143", 6771)).expect("left multicast");
    }
    trial.driver.close().expect("retire");
}

#[test]
fn isolated_wan_inbound_tcp_uses_the_exact_address_family() {
    if isolated() && std::env::var_os("ITO_WAN_NETEM").is_none() {
        download("tcp4");
        download("tcp6");
        eprintln!("ITO_LINK tcp=passed");
    }
}

#[test]
fn isolated_wan_inbound_utp_delivers_only_over_the_bound_udp_port() {
    if isolated() && std::env::var_os("ITO_WAN_NETEM").is_none() {
        download("utp4");
        download("utp6");
        eprintln!("ITO_LINK utp=passed");
    }
}

#[test]
fn isolated_wan_an_outgoing_utp_connection_uses_the_granted_source_port() {
    if isolated() && std::env::var_os("ITO_WAN_NETEM").is_none() {
        download("utp_local");
        eprintln!("ITO_LINK utp_out=passed");
    }
}

#[test]
fn isolated_wan_a_private_listener_requires_another_grant_after_the_handshake_owner_dies() {
    if isolated() && std::env::var_os("ITO_WAN_NETEM").is_none() {
        download("private6");
        eprintln!("ITO_LINK private_listener=passed");
    }
}

#[test]
fn isolated_wan_a_local_announcement_is_the_only_source_of_the_download() {
    if isolated() && std::env::var_os("ITO_WAN_NETEM").is_none() {
        download("local");
        eprintln!("ITO_LINK discovery=passed");
    }
}
