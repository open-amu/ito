//! Exercise two sealed HTTPS slots with distinct credentials. The first
//! peer stays in its handshake until its site fails and the route closes.

use super::*;
use ito_ports::network::TrackerEvent;
use std::io::{ErrorKind, Read};

struct Seconds(u64);
impl MonotonicClock for Seconds {
    fn elapsed(&self) -> Duration {
        Duration::from_secs(self.0)
    }
}

pub(super) fn on_failure(port: u16) {
    let second: u16 = std::env::var("ITO_WAN_TLS_SECOND")
        .expect("second origin")
        .parse()
        .expect("port");
    let first = TcpListener::bind(("11.0.0.1", 0)).expect("isolated first peer");
    first.set_nonblocking(true).expect("poll accept");
    let seed = Peer::site();
    let fallback = format!(
        "https://tracker.invalid:{second}/announce?passkey=secondary&fixture={}",
        seed.port()
    );
    let (storage, task) = enroll_pair(
        port,
        first.local_addr().expect("peer").port(),
        &fallback,
        true,
    );
    let trial = profile::attach_registered(
        &storage.database.path(),
        storage._workspace.path(),
        task,
        profile::site,
        |driver| driver,
    );
    let dns = Arc::new(Dns::default());
    let client = ito_tracker::Client::new(Duration::from_secs(8))
        .expect("timeout")
        .with_resolver(dns.clone())
        .with_platform_tls()
        .expect("test trust");
    let worker = trial.host.network().with_drivers(&trial.driver);
    let vault = profile::vault(&trial.host);
    let send = |policy, ordinal, time| {
        let target = TrackerTarget {
            scope: trial.client.scope,
            binding: trial.binding,
            protocol: TrackerProtocol::Https,
            slot: TrackerSlot::Initial(NonZeroU16::new(ordinal).expect("slot")),
        };
        worker.announce(
            policy,
            target,
            &vault.trackers(&client),
            &Seconds(time),
            false,
        )
    };
    let caps = [OutboundTcp, HttpsTracker].into();
    let grant = apply(&trial, true, caps);
    trial.driver.start_transfer(&trial.task()).expect("start");
    assert!(matches!(
        send(&grant, 1, 0),
        Ok(AnnounceProgress::Sent { offered: 1, .. })
    ));
    let mut socket = poll("first private peer", || {
        trial.driver.pump(trial.binding).expect("pump");
        match first.accept() {
            Ok((socket, _)) => Some(socket),
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(error) => panic!("accept {error}"),
        }
    });
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("bound reads");
    let mut handshake = [0; 68];
    socket.read_exact(&mut handshake).expect("first handshake");
    assert_eq!(&handshake[..20], b"\x13BitTorrent protocol");
    assert_eq!(
        send(&grant, 2, 1),
        Err(WorkerError::Tracker(TrackerError::Forbidden))
    );
    assert_eq!(dns.0.load(Ordering::Relaxed), 1);
    assert!(seed.peer_id().is_none());
    let old = cut::action(&trial);
    assert_eq!(
        send(&grant, 1, 30),
        Err(WorkerError::Tracker(TrackerError::Unavailable))
    );
    assert_eq!(
        send(&grant, 2, 31),
        Err(WorkerError::Tracker(TrackerError::Cancelled))
    );
    assert_eq!(dns.0.load(Ordering::Relaxed), 2);
    assert!(
        matches!(trial.driver.inspect_network(&old), NetworkInspection::Fenced(action) if action == old)
    );
    match socket.read(&mut handshake) {
        Ok(count) => assert_eq!(count, 0),
        Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
    }
    let live = apply(&trial, true, caps);
    assert!(cut::action(&trial).sequence > old.sequence);
    trial.driver.start_transfer(&trial.task()).expect("restart");
    assert!(matches!(
        send(&live, 2, 32),
        Ok(AnnounceProgress::Sent {
            offered: 1,
            event: TrackerEvent::Started,
            ..
        })
    ));
    verify_download(&trial, &seed);
    assert_eq!(
        send(&live, 1, 90),
        Err(WorkerError::Tracker(TrackerError::Forbidden))
    );
    assert_eq!(dns.0.load(Ordering::Relaxed), 3);
    assert_eq!(
        first.accept().expect_err("no old peer").kind(),
        ErrorKind::WouldBlock
    );
    apply(&trial, false, Default::default());
    trial.driver.close().expect("close");
    seed.finish();
}
