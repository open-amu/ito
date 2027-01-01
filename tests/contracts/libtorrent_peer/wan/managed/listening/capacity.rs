//! Keep every admitted peer connected while one more tries the same
//! listener. Count only complete BitTorrent handshakes.

use super::*;
use ito_profile::{TaskEdit, TaskLimits};
use std::{
    collections::BTreeSet,
    io::{self, Write},
    net::{SocketAddr, TcpStream},
};

const LIMIT: u32 = 200;

fn connect(target: SocketAddr) -> TcpStream {
    let socket = TcpStream::connect_timeout(&target, WAIT).expect("isolated listener");
    socket.set_read_timeout(Some(WAIT)).expect("read deadline");
    socket
        .set_write_timeout(Some(WAIT))
        .expect("write deadline");
    socket
}

fn greeting(index: u32) -> [u8; 68] {
    let mut packet = [0; 68];
    packet[..20].copy_from_slice(b"\x13BitTorrent protocol");
    packet[28..48].copy_from_slice(peer::HASH);
    packet[48..64].copy_from_slice(b"-ITEST0-capacity");
    packet[64..].copy_from_slice(&index.to_be_bytes());
    packet
}

fn refused(target: SocketAddr) {
    let mut extra = connect(target);
    // The kernel may deliver the reset before the client sends its ID.
    if let Err(error) = extra.write_all(&greeting(LIMIT)) {
        assert!(matches!(
            error.kind(),
            ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
        ));
    }
    match extra.read(&mut [0]) {
        Ok(n) => assert_eq!(n, 0, "extra peer received a handshake"),
        Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
    }
}

#[test]
fn isolated_wan_managed_accepts_two_hundred_handshakes_and_rejects_an_extra_peer() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let host = ManagedProfile::create(options(&db, &root)).expect("profile");
    let app = client(&host);
    let receipt = add(&app, &peer::metainfo());
    ready(&app, receipt);
    assert_eq!(TaskLimits::new(Some(LIMIT + 1), None, None), None);
    let limits = TaskLimits::new(Some(LIMIT), None, None).expect("two hundred peers");
    let edit = TaskEdit::Limits(limits);
    let task = receipt.task;
    let version = app
        .configure_task(task, edit, Some(receipt.control_version))
        .expect("raise ceiling");
    let settings =
        NetworkSettings::new([Listen].into(), NetworkLimits::default()).expect("inbound");
    host.configure_network(settings, Default::default())
        .expect("confirm listener");
    let target = poll("active TCP listener with the requested peer budget", || {
        let view = app.task_view(task).expect("review");
        assert_eq!(view.record.control_version, version);
        let Listening::Active { port, utp, mapping } = view.status.listening else {
            return None;
        };
        assert!(!utp);
        assert_eq!(mapping, Mapping::Off);
        let actual = view.status.network?.settings();
        assert_eq!(actual.capabilities(), settings.capabilities());
        assert_eq!(actual.limits(), NetworkLimits::new(Some(LIMIT), None, None));
        Some(SocketAddr::from(([11, 0, 0, 1], port)))
    });
    let mut sockets = Vec::new();
    let mut endpoints = BTreeSet::new();
    for index in 0..LIMIT {
        let mut socket = connect(target);
        let sent = greeting(index);
        socket.write_all(&sent).expect("offer distinct peer");
        let mut reply = [0; 68];
        socket.read_exact(&mut reply).expect("full handshake");
        assert!(reply[..20] == sent[..20] && reply[28..48] == peer::HASH[..]);
        assert!(endpoints.insert(socket.local_addr().expect("peer endpoint")));
        sockets.push(socket);
    }
    let verify = || {
        poll("all handshakes in the same sample", || {
            let peers = app.connected_peers(task).expect("live peers");
            if peers.len() < endpoints.len() {
                return None;
            }
            assert_eq!(peers.len(), endpoints.len());
            assert!(
                peers
                    .iter()
                    .map(|peer| peer.address)
                    .collect::<BTreeSet<_>>()
                    == endpoints
            );
            Some(())
        })
    };
    verify();
    refused(target);
    verify();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    for socket in sockets {
        let mut tail = socket.take(4096);
        assert!(io::copy(&mut tail, &mut io::sink()).expect("closed peer") < 4096);
    }
    eprintln!("ITO_LINK managed_capacity=passed");
}
