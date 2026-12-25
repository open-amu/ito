//! The local first hop accepts exactly two numeric CONNECT requests.
//! Both destinations are fixed by this isolated test before any packet.

use super::*;
use ito_domain::NetworkCapability::{HttpTracker, OutboundTcp, Proxy};
use ito_ports::network::{ProxyEndpoint, TrackerProtocol};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Shutdown, SocketAddrV4, TcpStream},
    sync::mpsc::{self, TryRecvError},
    thread,
};

const WAIT: Duration = Duration::from_secs(20);
const ISOLATED: Ipv4Addr = Ipv4Addr::new(11, 0, 0, 1);

fn tunnel(proxy: &TcpListener, port: u16) -> (TcpStream, TcpStream) {
    let end = Instant::now() + WAIT;
    let (mut client, local) = loop {
        match proxy.accept() {
            Ok(accepted) => break accepted,
            Err(err) if err.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                thread::yield_now();
            }
            Err(_) => panic!("expected a local SOCKS5 connection"),
        }
    };
    assert_eq!(local.ip(), Ipv4Addr::LOCALHOST);
    client.set_nonblocking(false).expect("blocking fixture");
    client.set_read_timeout(Some(WAIT)).expect("SOCKS deadline");
    client
        .set_write_timeout(Some(WAIT))
        .expect("write deadline");
    let mut greeting = [0; 3];
    client.read_exact(&mut greeting).expect("methods");
    assert_eq!(greeting, [5, 1, 0]);
    client.write_all(&[5, 0]).expect("no credentials");
    let mut message = [0; 10];
    client.read_exact(&mut message).expect("CONNECT");
    assert_eq!(&message[..4], &[5, 1, 0, 1]);
    assert_eq!(message[4..8], ISOLATED.octets());
    assert_eq!(message[8..], port.to_be_bytes());
    let target = SocketAddrV4::new(ISOLATED, port);
    let peer = TcpStream::connect_timeout(&target.into(), WAIT).expect("isolated destination");
    peer.set_read_timeout(Some(WAIT)).expect("read deadline");
    peer.set_write_timeout(Some(WAIT)).expect("write deadline");
    client
        .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 4, 56])
        .expect("established");
    (client, peer)
}

fn forward(source: &TcpStream, mut destination: &TcpStream) -> u64 {
    let limit = 512 * 1024;
    let count = io::copy(&mut source.take(limit), &mut destination).expect("tunnel data");
    assert!(count < limit);
    let _ = destination.shutdown(Shutdown::Write);
    count
}

fn exchange((client, endpoint): (TcpStream, TcpStream)) -> (u64, u64) {
    thread::scope(|scope| {
        let outbound = scope.spawn(|| forward(&client, &endpoint));
        let inbound = forward(&endpoint, &client);
        (outbound.join().expect("outbound tunnel"), inbound)
    })
}

// Hold both ends open after CONNECT. A completed one-file torrent may
// close its seed immediately, so observe its route before starting I/O.
fn inspect(trial: &Trial<()>, proxy: ProxyEndpoint) {
    let action = trial
        .host
        .store
        .network_status(trial.host.history, trial.binding)
        .expect("network status")
        .latest
        .expect("published policy")
        .action;
    let selection = trial.task().confirmed_selection().expect("selection");
    let identity = trial
        .driver
        .tracker_identity(&action, selection)
        .expect("identity");
    assert!(identity.proxy == Some(proxy));
    let NetworkInspection::Observed(live) = trial.driver.inspect_network(&action) else {
        panic!("missing physical proxy evidence")
    };
    assert!(live.matches(&action));
    assert_eq!(live.connections.tcp_out, 1);
    assert_eq!(live.connections.http_tracker, 1);
    assert_eq!(live.connections.local_network, 0);
}

fn address(station: &Station) -> u16 {
    let authority = station.url.strip_prefix("http://").expect("HTTP");
    let origin: SocketAddrV4 = authority
        .split_once('/')
        .expect("path")
        .0
        .parse()
        .expect("IP");
    assert_eq!(*origin.ip(), ISOLATED);
    origin.port()
}

pub(super) fn interrupt(cut: &cut::Cut) -> ! {
    let proxy = ProxyEndpoint::new(cut.port()).expect("previous first hop");
    let trial = cut.attach(|d| d.with_proxy(proxy).expect("first proxy"));
    let rule = apply(&trial, true, [OutboundTcp, HttpTracker, Proxy].into());
    trial.driver.start_transfer(&trial.task()).expect("start");
    assert!(matches!(
        request(&trial, &rule, proxy, NonZeroU16::MIN),
        AnnounceProgress::Sent { offered: 0, .. }
    ));
    cut.hold()
}

fn request(
    trial: &Trial<()>,
    rule: &NetworkSnapshot,
    proxy: ProxyEndpoint,
    ordinal: NonZeroU16,
) -> AnnounceProgress {
    let client = ito_tracker::Client::new(WAIT)
        .expect("timeout")
        .with_proxy(proxy);
    let vault = profile::vault(&trial.host);
    let target = TrackerTarget {
        scope: trial.client.scope,
        binding: trial.binding,
        protocol: TrackerProtocol::Http,
        slot: TrackerSlot::Initial(ordinal),
    };
    trial
        .host
        .network()
        .with_drivers(&trial.driver)
        .announce(rule, target, &vault.trackers(&client), &Clock, false)
        .expect("proxy announce")
}

#[test]
fn isolated_wan_both_announce_and_payload_pass_through_the_same_local_proxy() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback proxy");
    listener.set_nonblocking(true).expect("bounded accepts");
    let proxy = ProxyEndpoint::new(listener.local_addr().expect("local").port()).expect("port");
    let seed = Peer::seed();
    let tracker = Station::http(&seed);
    let origin = address(&tracker);
    let previous = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("first proxy");
    previous.set_nonblocking(true).expect("bounded accepts");
    let first = Station::empty();
    let port = address(&first);
    let (storage, task) = profile::create(&[&first, &tracker]);
    thread::scope(|scope| {
        scope.spawn(|| {
            let (get, reply) = exchange(tunnel(&previous, port));
            assert!(get > 100 && reply > 32);
        });
        cut::kill(
            &storage,
            task,
            "proxy",
            previous.local_addr().expect("proxy").port(),
        );
    });
    first.announced();
    let trial = profile::restart_route(&storage, task, |driver| {
        driver.with_proxy(proxy).expect("pin the local first hop")
    });
    let settings = [OutboundTcp, HttpTracker, Proxy].into();
    let rule = apply(&trial, true, settings);
    trial
        .driver
        .start_transfer(&trial.task())
        .expect("transfer");
    let (ready, waiting) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let seed_port = seed.port();
    let relay = thread::spawn(move || {
        let (get, reply) = exchange(tunnel(&listener, origin));
        assert!(get > 100 && reply > 32);
        let connection = tunnel(&listener, seed_port);
        ready.send(()).expect("connected peer");
        gate.recv_timeout(WAIT).expect("inspection");
        let (outbound, inbound) = exchange(connection);
        assert!(outbound > 68 && inbound > 262144);
        assert_eq!(
            listener.accept().expect_err("only two requests").kind(),
            ErrorKind::WouldBlock
        );
    });
    let reply = request(
        &trial,
        &rule,
        proxy,
        NonZeroU16::new(2).expect("new station"),
    );
    assert!(matches!(reply, AnnounceProgress::Sent { offered: 1, .. }));
    poll("peer tunnel", || {
        trial.driver.pump(trial.binding).expect("connect");
        match waiting.try_recv() {
            Ok(()) => Some(()),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => panic!("proxy stopped"),
        }
    });
    inspect(&trial, proxy);
    resume.send(()).expect("release peer tunnel");
    transfer::wait_for_pieces(&trial, 0..16);
    let path = &layout::payloads(&trial.directory, 1)[0];
    assert_eq!(std::fs::read(path).expect("payload"), peer::payload());
    assert_eq!(seed.bytes(), 262144);
    tracker.check(&seed);
    apply(&trial, false, settings);
    trial.driver.close().expect("withdraw and close");
    relay.join().expect("both tunnels");
    assert_eq!(
        previous.accept().expect_err("no stale proxy").kind(),
        ErrorKind::WouldBlock
    );
    seed.finish();
    eprintln!("ITO_LINK socks5=passed");
}
