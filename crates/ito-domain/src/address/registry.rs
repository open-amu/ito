//! IANA IPv4 and IPv6 special-purpose registries, grouped by identical
//! outcomes. Put exceptions after the enclosing entry for both consumers.

use super::{AddressScope, AddressScope::*};

// https://www.iana.org/assignments/iana-ipv4-special-registry/
// The retired 6to4 relay range and the benchmarking range stay closed.
pub(super) const V4: &[([u8; 4], u8, AddressScope)] = &[
    ([0; 4], 0, Global),
    ([0; 4], 8, Reserved),
    ([10, 0, 0, 0], 8, Private),
    ([100, 64, 0, 0], 10, Shared),
    ([127, 0, 0, 0], 8, Loopback),
    ([169, 254, 0, 0], 16, LinkLocal),
    ([172, 16, 0, 0], 12, Private),
    ([192, 0, 0, 0], 24, Reserved),
    ([192, 0, 0, 9], 32, Global),
    ([192, 0, 0, 10], 32, Global),
    ([192, 0, 2, 0], 24, Documentation),
    ([192, 88, 99, 0], 24, Reserved),
    ([192, 168, 0, 0], 16, Private),
    ([198, 18, 0, 0], 15, Reserved),
    ([198, 51, 100, 0], 24, Documentation),
    ([203, 0, 113, 0], 24, Documentation),
    ([224, 0, 0, 0], 4, Multicast),
    ([240, 0, 0, 0], 4, Reserved),
];

// https://www.iana.org/assignments/iana-ipv6-special-registry/
// Only allocated unicast space can be global by default. Treat the entire
// protocol assignment (including Teredo) as reserved except listed grants.
// The compatible and known NAT64 prefixes stay under the reserved default.
// Explicitly exclude 6to4 from global unicast even for globally routed relays.
pub(super) const V6: &[([u16; 8], u8, AddressScope)] = &[
    ([0; 8], 0, Reserved),
    ([0x2000, 0, 0, 0, 0, 0, 0, 0], 3, Global),
    ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23, Reserved),
    ([0x2001, 1, 0, 0, 0, 0, 0, 1], 128, Global),
    ([0x2001, 1, 0, 0, 0, 0, 0, 2], 128, Global),
    ([0x2001, 1, 0, 0, 0, 0, 0, 3], 128, Global),
    ([0x2001, 3, 0, 0, 0, 0, 0, 0], 32, Global),
    ([0x2001, 4, 0x112, 0, 0, 0, 0, 0], 48, Global),
    ([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28, Global),
    ([0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28, Global),
    ([0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32, Documentation),
    ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16, Reserved),
    ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20, Documentation),
    ([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7, Private),
    ([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10, LinkLocal),
    ([0xff00, 0, 0, 0, 0, 0, 0, 0], 8, Multicast),
];
