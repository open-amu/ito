//! Contiguous embeddings lift each IPv4 prefix into IPv6. The local-use
//! translation allocation has no universally valid IPv4 bit position.

use super::{AddressRule, AddressScope, V4};
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

// Prefix bits precede the IPv4 destination, independent of any suffix.
// The compatible form includes :: and ::1. Both fall under IPv4 0/8 for
// the public filter, but ::1 keeps its native loopback scope for callers.
const FORMS: &[(Ipv6Addr, u8)] = &[
    (Ipv6Addr::UNSPECIFIED, 96),
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96),
    (Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96),
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
];

pub(super) fn classify(ip: Ipv6Addr) -> Option<AddressScope> {
    let octets = ip.octets();
    if octets.starts_with(&[0, 0x64, 0xff, 0x9b, 0, 1]) {
        return Some(local_translation(octets));
    }
    FORMS.iter().find_map(|&(base, len)| {
        let difference = ip.to_bits() ^ base.to_bits();
        if difference.leading_zeros() < u32::from(len) {
            return None;
        }
        let first = usize::from(len / 8);
        let bytes = octets.get(first..)?.first_chunk::<4>()?;
        Some(AddressScope::ipv4(Ipv4Addr::from(*bytes)))
    })
}

// RFC 6052 §2.2 splits a /48 embedding around the zero octet. RFC 8215
// also permits subdivisions. Without a trusted translator configuration,
// recognize canonical local scopes but never infer public reachability.
fn local_translation(bytes: [u8; 16]) -> AddressScope {
    if bytes[8] != 0 || bytes[11..] != [0; 5] {
        return AddressScope::Reserved;
    }
    let inner = Ipv4Addr::new(bytes[6], bytes[7], bytes[9], bytes[10]);
    let scope = AddressScope::ipv4(inner);
    if scope == AddressScope::Global {
        AddressScope::Reserved
    } else {
        scope
    }
}

// Resolve the shape once at compile time. A widening or misaligned
// embedding must fail the build rather than skip a deny rule at runtime.
const COUNT: usize = FORMS.len() * V4.len();
pub(super) static RULES: [AddressRule; COUNT] = {
    let mut result = [AddressRule {
        network: IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        prefix_len: 0,
        global: false,
    }; COUNT];
    let mut index = 0;
    while index < COUNT {
        let (base, len) = FORMS[index / V4.len()];
        let (network, bits, scope) = V4[index % V4.len()];
        assert!(len <= 96 && len % 8 == 0 && bits <= 32);
        let embedded = (u32::from_be_bytes(network) as u128) << (96 - len);
        result[index] = AddressRule {
            network: IpAddr::V6(Ipv6Addr::from_bits(base.to_bits() | embedded)),
            prefix_len: len.checked_add(bits).expect("an embedding fits in IPv6"),
            global: matches!(scope, AddressScope::Global),
        };
        index += 1;
    }
    result
};
