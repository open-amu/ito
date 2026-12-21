//! Read the actual installed libtorrent filter. Feed it only generated test
//! addresses, with no discovery service, listener, or connection attempt.

use ito_domain::{AddressRule, AddressScope};
use std::{
    collections::BTreeSet,
    io::{Seek, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn neighbors(rule: AddressRule) -> impl Iterator<Item = IpAddr> {
    let prefix = u32::from(rule.prefix_len());
    let (first, width) = match rule.network() {
        IpAddr::V4(ip) => (u128::from(ip.to_bits()), 32),
        IpAddr::V6(ip) => (ip.to_bits(), 128),
    };
    let last = first
        | (u128::MAX >> (128 - width))
            .checked_shr(prefix)
            .unwrap_or(0);
    [
        first.checked_sub(1),
        Some(first),
        Some(last),
        last.checked_add(1),
    ]
    .into_iter()
    .flatten()
    .filter_map(move |value| match rule.network() {
        IpAddr::V4(_) => u32::try_from(value)
            .ok()
            .map(Ipv4Addr::from_bits)
            .map(IpAddr::V4),
        IpAddr::V6(_) => Some(IpAddr::V6(Ipv6Addr::from_bits(value))),
    })
}

fn readback(queries: &BTreeSet<IpAddr>) -> Vec<u8> {
    let mut input = tempfile::tempfile().expect("temporary filter input");
    writeln!(input, "{}", AddressRule::public_filter().count()).expect("table size");
    for rule in AddressRule::public_filter() {
        writeln!(
            input,
            "{} {} {}",
            rule.network(),
            rule.prefix_len(),
            u8::from(rule.is_global())
        )
        .expect("prefix");
    }
    writeln!(input, "{}", queries.len()).expect("query count");
    for address in queries {
        writeln!(input, "{address}").expect("query");
    }
    input.rewind().expect("rewind");
    let output = tempfile::tempfile().expect("native decisions");
    let mut child = Command::new(std::env::var_os("ITO_LT_ADDRESS").expect("native filter probe"))
        .stdin(input)
        .stdout(Stdio::from(output.try_clone().expect("output handle")))
        .spawn()
        .expect("start probe");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "filter probe exited with {status}");
                break;
            }
            Ok(None) if Instant::now() < deadline => std::thread::yield_now(),
            _ => {
                ito_contracts::crash::reap(&mut child);
                panic!("missing filter readback");
            }
        }
    }
    let mut output = output;
    output.rewind().expect("rewind");
    std::io::read_to_string(output)
        .expect("readback")
        .trim_end()
        .as_bytes()
        .to_vec()
}

#[test]
fn every_native_filter_boundary_matches_candidate_classification_after_installation() {
    let mut queries: BTreeSet<_> = AddressRule::public_filter().flat_map(neighbors).collect();
    for text in [
        "::1",
        "::ffff:127.0.0.1",
        "::8.8.8.8",
        "::ffff:8.8.8.8",
        "64:ff9b::808:808",
        "2002:808:808::1",
        "64:ff9b:1:101:1:100::",
        "64:ff9b:1:a9fe:a9:fe00::",
        "2002:7f00:1::808:808",
    ] {
        queries.insert(text.parse().expect("embedded address"));
    }
    let observed = readback(&queries);
    assert_eq!(queries.len(), observed.len());
    for (ip, actual) in queries.into_iter().zip(observed) {
        let expected = AddressScope::classify(ip) == AddressScope::Global;
        assert_eq!(actual, if expected { b'1' } else { b'0' }, "{ip}");
    }
}
