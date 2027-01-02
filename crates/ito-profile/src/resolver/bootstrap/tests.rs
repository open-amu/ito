//! The resolver and local interface probe are both injected. No test opens a socket.

use super::{Bootstrap, BootstrapDns, Probe};
use crate::{MAX_DNS_ANSWERS, Resolver, SourceError, TrackerError};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

mod dual;
mod names;
mod refresh;

const PEER: Ipv4Addr = Ipv4Addr::new(11, 0, 0, 1);
const LOCAL: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 1);
const ONE: &str = "a.invalid:6881";
type Answers = [Ipv4Addr; MAX_DNS_ANSWERS];
type Reply = Result<usize, TrackerError>;

fn cache(f: impl Fn(&str, &mut Answers) -> Reply + Send + Sync + 'static) -> BootstrapDns {
    struct Inject<F>(F);
    impl<F: Fn(&str, &mut Answers) -> Reply + Send + Sync> Resolver for Inject<F> {
        fn lookup(&self, name: &str, answers: &mut Answers) -> Reply {
            (self.0)(name, answers)
        }
    }
    BootstrapDns::Custom(Arc::new(Inject(f)))
}

#[test]
fn defaults_use_the_same_cache_and_custom_input_replaces_the_whole_list() {
    let defaults = Probe::new(
        false,
        Bootstrap::default(),
        cache(|name, answers| {
            assert!(matches!(
                name,
                "dht.libtorrent.org" | "router.bittorrent.com"
            ));
            answers.fill(PEER);
            Ok(MAX_DNS_ANSWERS)
        }),
    );
    let route = defaults
        .resolve_with(Instant::now(), || true, |_| Some(LOCAL.into()))
        .expect("route");
    assert_eq!(route.local(), LOCAL);
    assert_eq!(
        route.nodes(false),
        [
            SocketAddr::from((PEER, 25401)),
            SocketAddr::from((PEER, 6881))
        ]
    );

    let name = ONE.to_ascii_uppercase();
    let nodes = Bootstrap::new(&[&name, "11.0.0.1:6881", "b.invalid:9000"]).expect("custom");
    drop(name);
    let probe = Probe::new(
        false,
        nodes,
        cache(|name, answers| {
            if name == "b.invalid" {
                return Err(TrackerError::Busy);
            }
            assert_eq!(name, "a.invalid");
            answers[0] = PEER;
            Ok(1)
        }),
    );
    let route = probe
        .resolve_with(Instant::now(), || true, |_| Some(LOCAL.into()))
        .expect("replacement");
    assert_eq!(route.nodes(false), [SocketAddr::from((PEER, 6881))]);
}

#[test]
fn refuse_ambiguous_nonpublic_duplicate_and_unbounded_configuration_before_lookup() {
    assert!(matches!(Bootstrap::new(&[]), Err(SourceError::Invalid)));
    assert!(matches!(
        Bootstrap::new(&[ONE; 17]),
        Err(SourceError::Limit)
    ));
    assert!(matches!(
        Bootstrap::new(&[ONE, "A.Invalid.:6881"]),
        Err(SourceError::Invalid)
    ));
    for input in [
        "",
        "test",
        "local:6881",
        "x.local:6881",
        "x.LOCALHOST.:6881",
        "x.onion:6881",
        "a..b:6881",
        "a-.b:6881",
        "a.b:0",
        "a.b:1023",
        "a.b:65536",
        "a.b:+6881",
        "udp://a.b:6881",
        "a.b:6881/",
        "a.b:6881?key",
        "a.b/c:6881",
        "user@a.b:6881",
        "127.0.0.1:6881",
        "127.1:6881",
        "0x7f000001:6881",
        "[::1]:6881",
        "100.64.0.1:6881",
    ] {
        assert!(
            matches!(Bootstrap::new(&[ONE, input]), Err(SourceError::Invalid)),
            "{input}"
        );
    }
    let names = (0..16)
        .map(|i| format!("n{i}.invalid:65535"))
        .collect::<Vec<_>>();
    let nodes =
        Bootstrap::new(&names.iter().map(String::as_str).collect::<Vec<_>>()).expect("limit");
    let probe = Probe::new(
        false,
        nodes,
        cache(|host, answers| {
            let n: u8 = host[1..]
                .split('.')
                .next()
                .expect("label")
                .parse()
                .expect("index");
            answers[0] = Ipv4Addr::new(11, 0, 0, n + 1);
            Ok(1)
        }),
    );
    assert_eq!(
        probe
            .resolve_with(Instant::now(), || true, |_| Some(LOCAL.into()))
            .expect("all")
            .nodes(false)
            .len(),
        16
    );
}

#[test]
fn a_miss_and_an_unusable_local_route_still_allow_an_independent_public_contact() {
    let nodes = Bootstrap::new(&[ONE, "11.0.0.1:1024", "11.0.0.1:1025"]).expect("input");
    let probe = Probe::new(
        false,
        nodes,
        cache(|name, _| {
            assert_eq!(name, "a.invalid");
            Err(TrackerError::Unavailable)
        }),
    );
    let ports = std::cell::RefCell::new(Vec::new());
    let route = probe
        .resolve_with(
            Instant::now(),
            || true,
            |peer| {
                ports.borrow_mut().push(peer.port());
                (peer.port() == 1025).then_some(LOCAL.into())
            },
        )
        .expect("second interface");
    assert_eq!(route.local(), LOCAL);
    assert_eq!(ports.into_inner(), [1024, 1025]);
    assert_eq!(route.nodes(false).len(), 2);
}

#[test]
fn never_probe_a_prefix_of_a_bad_reply_or_publish_an_invalid_local_address() {
    for count in [0, MAX_DNS_ANSWERS, MAX_DNS_ANSWERS + 1, usize::MAX] {
        let probe = Probe::new(
            false,
            Bootstrap::new(&[ONE]).expect("input"),
            cache(move |_, answers| {
                answers.fill(PEER);
                if count == MAX_DNS_ANSWERS {
                    answers[MAX_DNS_ANSWERS - 1] = LOCAL;
                }
                Ok(count)
            }),
        );
        assert!(
            probe
                .resolve_with(Instant::now(), || true, |_| panic!("invalid answer"))
                .is_none()
        );
    }
    let probe = Probe::new(
        false,
        Bootstrap::new(&["11.0.0.1:1024"]).expect("literal"),
        cache(|_, _| panic!("literal")),
    );
    let mut now = Instant::now();
    for ip in [None, Some(Ipv4Addr::LOCALHOST), Some(Ipv4Addr::UNSPECIFIED)] {
        assert!(
            probe
                .resolve_with(now, || true, |_| ip.map(Into::into))
                .is_none()
        );
        now += Duration::from_secs(1);
    }
    let ip = Ipv4Addr::new(192, 168, 1, 2);
    assert_eq!(
        probe
            .resolve_with(now, || true, |_| Some(ip.into()))
            .expect("retry")
            .local(),
        ip
    );
}
