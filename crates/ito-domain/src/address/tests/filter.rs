//! Independently emulate native prefix precedence at every boundary.

use crate::{AddressRule, AddressScope, AddressScope::Global};
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

// Exercise the native consumer's last-rule-wins contract independently
// of the domain's prefix lookup. A partially installed filter is never used.
pub(super) fn filtered(addr: IpAddr) -> bool {
    let mut global = None;
    for rule in AddressRule::public_filter() {
        let width = rule.prefix_len();
        let overlaps = match (rule.network(), addr) {
            (IpAddr::V4(base), IpAddr::V4(ip)) => {
                (ip.to_bits() & u32::MAX.checked_shl(32 - u32::from(width)).unwrap_or(0))
                    == base.to_bits()
            }
            (IpAddr::V6(base), IpAddr::V6(ip)) => {
                (ip.to_bits() & u128::MAX.checked_shl(128 - u32::from(width)).unwrap_or(0))
                    == base.to_bits()
            }
            _ => false,
        };
        if overlaps {
            global = Some(rule.is_global());
        }
    }
    global.expect("both address families have default rules")
}

#[test]
fn both_ends_and_both_neighbors_of_every_emitted_prefix_match_the_candidate_check() {
    for rule in AddressRule::public_filter() {
        let (base, bits) = match rule.network() {
            IpAddr::V4(ip) => (u128::from(ip.to_bits()), 32),
            IpAddr::V6(ip) => (ip.to_bits(), 128),
        };
        let shift = bits - u32::from(rule.prefix_len());
        let host = 1u128.checked_shl(shift).map_or(u128::MAX, |n| n - 1);
        assert_eq!(base & host, 0);
        let last = base | host;
        for value in [
            base.checked_sub(1),
            Some(base),
            Some(last),
            last.checked_add(1),
        ]
        .into_iter()
        .flatten()
        {
            let ip = match rule.network() {
                IpAddr::V4(_) => {
                    let Ok(n) = u32::try_from(value) else {
                        continue;
                    };
                    IpAddr::V4(Ipv4Addr::from_bits(n))
                }
                IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::from_bits(value)),
            };
            assert_eq!(filtered(ip), AddressScope::classify(ip) == Global, "{ip}");
        }
    }
}

#[test]
fn translation_and_relay_prefixes_cannot_inherit_public_or_local_permissions() {
    for rule in AddressRule::public_filter() {
        let IpAddr::V4(base) = rule.network() else {
            continue;
        };
        let [a, b, c, d] = base.octets();
        let high = u16::from_be_bytes([a, b]);
        let low = u16::from_be_bytes([c, d]);
        let expected = AddressScope::classify(IpAddr::V4(base));
        let mapped = IpAddr::V6(base.to_ipv6_mapped());
        assert_eq!(AddressScope::classify(mapped), expected, "{mapped}");
        assert_eq!(filtered(mapped), expected == Global, "{mapped}");
        for ip in [
            Ipv6Addr::new(0, 0, 0, 0, 0, 0, high, low),
            Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, high, low),
            Ipv6Addr::new(0x2002, high, low, 0xffff, 0, 0, 0x808, 0x808),
        ] {
            let addr = IpAddr::V6(ip);
            assert_eq!(
                AddressScope::classify(addr),
                AddressScope::Reserved,
                "{addr}"
            );
            assert!(!filtered(addr), "{addr}");
        }
    }
}
