//! Only the Linux default route identifies the router. A failed mapping
//! must leave both the listener and the ordinary tracker download usable.

use super::*;
use crate::wan::gateway::{Gateway, TCP, UDP};
use ito_domain::NetworkCapability::PortMapping;
use std::{env, fs, net::Ipv4Addr, thread};

const SOURCE: Ipv4Addr = Ipv4Addr::new(10, 253, 0, 5);
const ROUTER: Ipv4Addr = Ipv4Addr::new(10, 253, 0, 197);
const PORT: u16 = 24_501;
const EXTERNAL: u16 = 48_001;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Accepted,
    DenyUdp,
    Retry,
    Silent,
}

#[test]
fn managed_mapping_requires_the_observed_gateway() {
    if env::var("ITO_WAN_GATEWAY").as_deref() != Ok("1") {
        return;
    }
    assert_eq!(env::var("ITO_ISOLATED_WAN").as_deref(), Ok("1"));
    assert!(env::var_os("ITO_WAN_NETEM").is_none());
    assert!(env::var_os("ITO_WAN_IPV6_ONLY").is_none());
    let _slot = slots::Slot::acquire();
    for case in [Case::Accepted, Case::DenyUdp, Case::Silent, Case::Retry] {
        check_namespace();
        mapping(case);
    }
    check_namespace();
    eprintln!("ITO_LINK managed_mapping=passed");
}

fn check_namespace() {
    assert!(isolated());
    let table = fs::read_to_string("/proc/net/route").expect("IPv4 routes");
    let mut rows = table.lines().skip(1);
    let row: Vec<_> = rows
        .next()
        .expect("one default")
        .split_whitespace()
        .collect();
    assert!(rows.next().is_none());
    assert_eq!(row.len(), 11);
    assert_eq!(row[0], "lo");
    let field = |i: usize| u32::from_str_radix(row[i], 16).expect("route field");
    assert_eq!(field(1), 0);
    assert_eq!(field(7), 0);
    assert_eq!(field(3) & 0x203, 3);
    assert!(Ipv4Addr::from(field(2).to_ne_bytes()) == ROUTER);
    // The gateway is a local route, not an address assigned to the
    // listener. Prove local delivery before the profile can send to it.
    let probe = UdpSocket::bind((ROUTER, 0)).expect("local next hop");
    probe.set_read_timeout(Some(WAIT)).expect("deadline");
    let target = probe.local_addr().expect("probe");
    probe.send_to(b"local", target).expect("loopback only");
    let mut bytes = [0; 6];
    let (n, from) = probe.recv_from(&mut bytes).expect("local delivery");
    assert!(from == target);
    assert_eq!(&bytes[..n], b"local");
}

fn mapping(case: Case) {
    let mut router = Gateway::bind_for(SOURCE, ROUTER, PORT);
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let host = ManagedProfile::create(
        options(&db, &root)
            .resolver(dns.clone())
            .listening_port(PORT - 1)
            .expect("port block"),
    )
    .expect("managed profile");
    let app = client(&host);
    let site = wire::Http::new();
    let task = select_from(&app, &peer::metainfo(), &site.url());
    ready(&app, task);
    assert_eq!(
        app.task_view(task.task).expect("offline").status.listening,
        Listening::Off
    );
    router.quiet();
    site.quiet();
    let grant = NetworkSettings::new(
        [Listen, Utp, HttpTracker, OutboundTcp, PortMapping].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("limits"),
    )
    .expect("mapping policy");
    let start = Instant::now();
    host.configure_network(grant, Default::default())
        .expect("grant");
    if case == Case::Silent {
        // No state-changing operation, including deletion, is justified.
        for _ in 0..3 {
            router.query(false);
        }
    } else {
        router.query(true);
        router.exchange(TCP, false, true);
        site.quiet();
        router.exchange(UDP, false, case == Case::Accepted);
        if matches!(case, Case::DenyUdp | Case::Retry) {
            // A positive TCP reply alone cannot authorize publication.
            // Even the denied UDP request has a cleanup obligation.
            router.exchange(TCP, true, true);
            router.exchange(UDP, true, true);
        }
    }
    let (mapping, effective, advertised) = if case == Case::Accepted {
        (Mapping::Active, grant, EXTERNAL)
    } else {
        (Mapping::Failed, settings(Route::Outgoing), PORT)
    };
    let request = site.request(advertised);
    poll("listener and effective mapping policy", || {
        let status = app.task_view(task.task).expect("current").status;
        let expected = Listening::Active {
            port: PORT,
            utp: true,
            mapping,
        };
        if status.listening != expected {
            return None;
        }
        assert_eq!(status.network?.settings(), effective);
        Some(())
    });
    if case == Case::Silent {
        assert!(start.elapsed() >= Duration::from_millis(1750));
    }
    assert_eq!(
        TcpListener::bind((SOURCE, PORT)).expect_err("TCP").kind(),
        ErrorKind::AddrInUse
    );
    assert_eq!(
        UdpSocket::bind((SOURCE, PORT)).expect_err("uTP").kind(),
        ErrorKind::AddrInUse
    );
    router.quiet();
    if matches!(case, Case::Accepted | Case::Retry) {
        // Leave the writer incomplete. Only shutdown can release the lease.
        wire::respond(request, None);
        if case == Case::Retry {
            router.closed();
            drop(router);
            host.configure_network(effective, Default::default())
                .expect("opt out");
            let active = |mapping| {
                let status = app.task_view(task.task).expect("current").status;
                (status.listening
                    == Listening::Active {
                        port: PORT,
                        utp: true,
                        mapping,
                    })
                .then_some(())
            };
            poll("opt out", || active(Mapping::Off));
            router = Gateway::bind_for(SOURCE, ROUTER, PORT);
            host.configure_network(grant, Default::default())
                .expect("opt in");
            router.query(true);
            router.exchange(TCP, false, true);
            router.exchange(UDP, false, true);
            poll("new mapping", || active(Mapping::Active));
            let reduced = NetworkSettings::new(
                grant.capabilities(),
                NetworkLimits::new(Some(16), Some(1_000_000), Some(1_000_000))
                    .expect("reduced limits"),
            )
            .expect("reduced grant");
            host.configure_network(reduced, Default::default())
                .expect("reduce share");
            router.exchange(TCP, true, true);
            router.exchange(UDP, true, true);
            router.next_lease();
            router.query(true);
            router.exchange(TCP, false, true);
            router.exchange(UDP, false, true);
            poll("mapping under the reduced budget", || {
                active(Mapping::Active)?;
                let status = app.task_view(task.task).expect("current").status;
                (status.network?.settings() == reduced).then_some(())
            });
        }
        thread::scope(|scope| {
            let closing = scope.spawn(|| host.shutdown(WAIT));
            router.exchange(TCP, true, true);
            assert!(!closing.is_finished());
            router.exchange(UDP, true, true);
            assert_eq!(closing.join().expect("join"), Ok(ShutdownState::Clean));
        });
    } else {
        wire::transfer(Route::Outgoing, PORT, Some(request));
        let reader = app.open_reader(task.task, file(), WAIT).expect("reader");
        let expected = peer::payload();
        let mut bytes = vec![0; expected.len()];
        assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
        assert_eq!(bytes, expected);
        reader.cancel();
        assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    }
    router.closed();
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
    let _tcp = TcpListener::bind((SOURCE, PORT)).expect("TCP released");
    let _udp = UdpSocket::bind((SOURCE, PORT)).expect("UDP released");
}
