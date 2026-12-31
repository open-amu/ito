//! Observe both gateway replies before publishing a local listener. A stale
//! topic must withdraw multicast and both mappings without a second grant.

use super::*;
use std::{
    fs,
    io::ErrorKind,
    net::{SocketAddr, TcpListener, UdpSocket},
    thread,
    time::Duration,
};

fn until<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "missing local receipt");
        thread::yield_now();
    }
}

fn receive(router: &UdpSocket, size: usize, mut advance: impl FnMut()) -> ([u8; 13], SocketAddr) {
    let mut request = [0; 13];
    let (length, source) = until(|| match router.recv_from(&mut request) {
        Ok(value) => Some(value),
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            advance();
            None
        }
    });
    assert_eq!(source.ip(), HOST);
    assert_eq!(length, size);
    (request, source)
}

fn assignment(
    router: &UdpSocket,
    client: SocketAddr,
    protocol: u8,
    internal: u16,
    external: u16,
    advance: impl FnMut(),
) {
    let (request, source) = receive(router, 12, advance);
    assert_eq!(source, client);
    assert_eq!(request[..4], [0, protocol, 0, 0]);
    assert_eq!(request[4..6], internal.to_be_bytes());
    let seconds: u32 = if external == 0 { 0 } else { 7200 };
    let proposed = if external == 0 { 0 } else { internal };
    assert_eq!(request[6..8], proposed.to_be_bytes());
    assert_eq!(request[8..12], seconds.to_be_bytes());
    let mut reply = [0; 16];
    reply[1] = protocol + 128;
    reply[4..8].copy_from_slice(&100u32.to_be_bytes());
    reply[8..10].copy_from_slice(&internal.to_be_bytes());
    reply[10..12].copy_from_slice(&external.to_be_bytes());
    reply[12..].copy_from_slice(&seconds.to_be_bytes());
    router.send_to(&reply, source).expect("local reply");
}

#[test]
fn isolated_lan_mapping_is_confirmed_before_announcement_and_deleted_after_a_topic_change() {
    if std::env::var("ITO_ISOLATED_LAN").as_deref() != Ok("1") {
        return;
    }
    let interfaces = fs::read_to_string("/proc/net/dev").expect("interfaces");
    let names = interfaces
        .lines()
        .skip(2)
        .map(|line| line.split_once(':').expect("device").0.trim())
        .collect::<Vec<_>>();
    assert_eq!(names, ["lo"]);
    assert_eq!(
        fs::read_to_string("/proc/net/route")
            .expect("routes")
            .lines()
            .count(),
        1
    );

    let router = UdpSocket::bind((NEAR, 5351)).expect("test gateway");
    router.set_nonblocking(true).expect("nonblocking");
    let socket = TcpListener::bind((HOST, 0)).expect("TCP listener");
    let SocketAddr::V4(tcp) = socket.local_addr().expect("bound") else {
        panic!("expected IPv4")
    };
    let datagram = UdpSocket::bind((HOST, 0)).expect("UDP listener");
    let udp = datagram.local_addr().expect("UDP port").port();
    let mut remote =
        crate::backend::local::LocalDiscovery::open(NEAR, 24, TOPIC, 6881).expect("remote");
    let cfg = config(tcp.port())
        .with_mapping(NEAR)
        .expect("gateway")
        .with_local_discovery(24)
        .expect("local");
    let policy = settings([
        Listen,
        Utp,
        LocalNetwork,
        NetworkCapability::LocalDiscovery,
        PortMapping,
    ]);
    let mut owner = Listener::default();
    owner
        .activate(
            &cfg,
            policy,
            SourcePrivacy::Public,
            TOPIC,
            tcp.into(),
            Some(udp),
        )
        .expect("bind");
    assert_eq!(
        router
            .peek_from(&mut [0; 1])
            .expect_err("no premature requests")
            .kind(),
        ErrorKind::WouldBlock
    );
    let (query, client) = receive(&router, 2, || {
        assert_eq!(owner.discover(TOPIC), Err(DriverError::Pending));
        assert_eq!(
            owner.inspect(tcp.into(), Some(udp), Instant::now()),
            Err(DriverError::Pending)
        );
    });
    assert_eq!(query[..2], [0, 0]);
    router
        .send_to(&[0, 128, 0, 0, 0, 0, 0, 100, 12, 0, 0, 1], client)
        .expect("address response");
    for (protocol, internal, external) in [(2, tcp.port(), 48001), (1, udp, 48002)] {
        assignment(&router, client, protocol, internal, external, || {
            assert_eq!(owner.discover(TOPIC), Err(DriverError::Pending));
            assert_eq!(
                owner.inspect(tcp.into(), Some(udp), Instant::now()),
                Err(DriverError::Pending)
            );
        });
    }
    let ports = until(
        || match owner.inspect(tcp.into(), Some(udp), Instant::now()) {
            Ok(crate::backend::listener::Proof::Mapped(ports)) => Some(ports),
            Err(DriverError::Pending) => None,
            _ => panic!("no mapping"),
        },
    );
    assert_eq!((ports.tcp(), ports.udp()), (48001, Some(48002)));
    assert!(remote.poll().expect("not announced yet").is_empty());
    remote.announce().expect("peer");
    let peers = until(|| {
        let peers = owner.discover(TOPIC).expect("confirmed listener");
        (!peers.is_empty()).then_some(peers)
    });
    assert_eq!(peers, [SocketAddrV4::new(NEAR, 6881)]);
    let local = until(|| {
        let peers = remote.poll().expect("local publication");
        (!peers.is_empty()).then_some(peers)
    });
    assert_eq!(local, [tcp]);

    assert_eq!(owner.discover([43; 20]), Err(DriverError::Unauthorized));
    assert!(!owner.is_closed());
    assert!(!owner.inhibited());
    assert_eq!(
        owner.activate(
            &cfg,
            policy,
            SourcePrivacy::Public,
            TOPIC,
            tcp.into(),
            Some(udp)
        ),
        Err(DriverError::Unauthorized)
    );
    remote.close().expect("remote closed");
    let _released = UdpSocket::bind(("239.192.152.143", 6771)).expect("local left before cleanup");
    for (protocol, internal) in [(2, tcp.port()), (1, udp)] {
        assignment(&router, client, protocol, internal, 0, || {
            assert_eq!(owner.revoke(Instant::now()), Err(DriverError::Pending));
            assert!(!owner.inhibited());
        });
    }
    until(|| match owner.revoke(Instant::now()) {
        Ok(()) => Some(()),
        Err(DriverError::Pending) => None,
        _ => panic!("unconfirmed cleanup"),
    });
    assert!(owner.is_closed());
    assert!(!owner.inhibited());
    assert_eq!(owner.revoke(Instant::now()), Ok(()));
    println!("ITO_LAN mapping=passed");
}
