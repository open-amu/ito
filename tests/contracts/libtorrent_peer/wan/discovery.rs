//! A genuine KRPC discovery is the sole source of the sixteen-piece transfer.
//! The harness has no default route and only two simulated global addresses.

use super::*;
use ito_domain::NetworkCapability::{Dht, OutboundTcp, Pex};
use ito_libtorrent::DiscoveryConfig;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

const LOCAL: Ipv4Addr = Ipv4Addr::new(12, 0, 0, 1);

fn respond(socket: &UdpSocket, seed: Option<&Peer>) -> u16 {
    let mut packet = [0; 1501];
    let (n, origin) = socket.recv_from(&mut packet).expect("lookup");
    assert_eq!(origin.ip(), LOCAL);
    let message = &packet[..n];
    assert!(message.windows(9).any(|key| key == b"get_peers"));
    let tx = message
        .windows(5)
        .position(|v| v == b"1:t2:")
        .expect("transaction")
        + 5;
    let mut response = b"d1:rd2:id20:NNNNNNNNNNNNNNNNNNNN5:nodes0:5:token6:issued".to_vec();
    if let Some(peer) = seed {
        assert!(message.windows(20).any(|v| v == peer::HASH));
        response.extend_from_slice(b"6:valuesl6:\x0b\x00\x00\x01");
        response.extend_from_slice(&peer.port().to_be_bytes());
        response.push(b'e');
    }
    response.extend_from_slice(b"e1:t2:");
    response.extend_from_slice(&message[tx..tx + 2]);
    response.extend_from_slice(b"1:y1:re");
    socket.send_to(&response, origin).expect("response");
    origin.port()
}

#[test]
fn isolated_wan_a_read_only_dht_socket_is_the_only_source_of_a_public_download() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let socket = UdpSocket::bind((LOCAL, 0)).expect("isolated router");
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("deadline");
    let address = SocketAddrV4::new(LOCAL, socket.local_addr().expect("bound").port());
    let seed = Peer::seed();
    let config = DiscoveryConfig::new(LOCAL.into(), &[address.into()]).expect("bootstrap");
    let (storage, id) = profile::create(&[]);
    let trial = profile::attach_with(
        &storage.database.path(),
        storage._workspace.path(),
        id,
        |d| d.with_discovery(config).expect("enroll"),
    );
    let caps = [OutboundTcp, Dht, Pex].into();
    apply(&trial, true, caps);
    let port = respond(&socket, None);
    trial.driver.start_transfer(&trial.task()).expect("start");
    let worker = std::thread::spawn(move || {
        assert_eq!(respond(&socket, Some(&seed)), port);
        seed
    });
    transfer::wait_for_pieces(&trial, 0..16);
    let peer = worker.join().expect("authorized query");
    assert_eq!(peer.bytes(), 262144);
    assert_eq!(
        std::fs::read(&layout::payloads(&trial.directory, 1)[0]).expect("read"),
        peer::payload()
    );
    apply(&trial, false, caps);
    let _rebound = UdpSocket::bind((LOCAL, port)).expect("discovery fully closed");
    trial.driver.close().expect("close");
    peer.finish();
    eprintln!("ITO_LINK dht_download=passed");
}
