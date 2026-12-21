//! Check independent registry examples and the public filter at every transition.

use super::{AddressScope, AddressScope::*};
mod filter;
use filter::filtered;

fn check(expected: AddressScope, examples: &[&str]) {
    for example in examples {
        let address = example.parse().expect("test address");
        assert_eq!(AddressScope::classify(address), expected, "{example}");
        assert_eq!(filtered(address), expected == Global, "{example}");
    }
}

#[test]
fn special_ipv4_allocations_override_the_public_default_and_respect_exceptions() {
    check(
        Private,
        &["10.0.0.0", "172.16.0.1", "172.31.255.255", "192.168.0.1"],
    );
    check(Shared, &["100.64.0.0", "100.127.255.255"]);
    check(Loopback, &["127.0.0.0", "127.255.255.255"]);
    check(LinkLocal, &["169.254.169.254", "169.254.255.255"]);
    check(Multicast, &["224.0.0.0", "239.255.255.255"]);
    check(Documentation, &["192.0.2.1", "198.51.100.1", "203.0.113.1"]);
    check(
        Reserved,
        &[
            "0.0.0.0",
            "0.255.255.255",
            "192.0.0.7",
            "192.0.0.8",
            "192.0.0.11",
            "192.0.0.170",
            "192.0.0.171",
            "192.88.99.1",
            "192.88.99.2",
            "198.18.0.0",
            "198.19.255.255",
            "240.0.0.0",
            "255.255.255.255",
        ],
    );
    check(
        Global,
        &[
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.0.9",
            "192.0.0.10",
            "192.31.196.1",
            "192.52.193.1",
            "192.175.48.1",
            "198.20.0.0",
        ],
    );
}

#[test]
fn special_ipv6_allocations_override_unicast_and_unassigned_space_stays_closed() {
    check(Loopback, &["::1"]);
    check(Private, &["fc00::", "fdff:ffff::1"]);
    check(LinkLocal, &["fe80::1", "febf:ffff::1"]);
    check(Multicast, &["ff02::1", "ff0e::1"]);
    check(
        Documentation,
        &["2001:db8::1", "3fff::", "3fff:fff:ffff::1"],
    );
    check(
        Reserved,
        &[
            "::",
            "100::1",
            "100:0:0:1::1",
            "2001::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2001:1::4",
            "2001:2::1",
            "2001:10::1",
            "2001:1ff::1",
            "4000::",
            "5f00::1",
            "fec0::",
        ],
    );
    check(
        Global,
        &[
            "2001:1::1",
            "2001:1::2",
            "2001:1::3",
            "2001:3::",
            "2001:4:112::1",
            "2001:20::1",
            "2001:30::1",
            "2001:200::1",
            "2620:4f:8000::1",
            "3fff:1000::",
        ],
    );
}

#[test]
fn tunnel_suffixes_cannot_turn_a_local_endpoint_into_a_global_one() {
    check(
        Loopback,
        &[
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::808:808",
            "64:ff9b:1:7f00:0:100::",
        ],
    );
    check(
        LinkLocal,
        &["::ffff:169.254.169.254", "64:ff9b:1:a9fe:a9:fe00::"],
    );
    check(Private, &["64:ff9b:1:a00:0:700::", "2002:c0a8:1:ffff::1"]);
    check(Documentation, &["64:ff9b:1:c000:2:2100::"]);
    check(Shared, &["64:ff9b:1:6440:0:100::"]);
    check(
        Global,
        &[
            "::8.8.8.8",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ],
    );
    // Local-use translation prefixes can be subdivided. An untrusted
    // suffix or a seemingly global inner address grants no public route.
    check(
        Reserved,
        &[
            "64:ff9b:1:101:1:100::",
            "64:ff9b:1:a00:100:700::",
            "64:ff9b:1:a00:0:700::1",
            "64:ff9b:1::808:808",
        ],
    );
}
