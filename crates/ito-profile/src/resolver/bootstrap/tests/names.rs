//! Never let a cache interpret an ambiguous name as a literal, URL or local query.

use super::*;

#[test]
fn only_bracketed_global_ipv6_contacts_with_distinct_wire_addresses_are_allowed() {
    let peer = "[2001:4860:1::2]:6881";
    assert!(Bootstrap::new(&[peer, ONE, "11.0.0.1:6881"]).is_ok());
    assert!(Bootstrap::new(&[peer, "[2001:4860:1::2]:65535"]).is_ok());
    assert!(matches!(
        Bootstrap::new(&[peer, "[2001:4860:1:0:0:0:0:2]:6881"]),
        Err(SourceError::Invalid)
    ));
    for input in [
        "2001:4860:1::2:6881",
        "[2001:4860:1::2]",
        "[2001:4860:1::2%0]:6881",
        "[2001:4860:1::2%1]:6881",
        "[2001:4860:1::2]:1023",
        "[2001:4860:1::2]:65536",
        "[2001:4860:1::2]:+6881",
        "[2001:4860:1::2]:6881/",
        "[fe80::1]:6881",
        "[fc00::1]:6881",
        "[2001:db8::1]:6881",
        "[::ffff:11.0.0.1]:6881",
        "[::]:6881",
    ] {
        assert!(
            matches!(Bootstrap::new(&[input]), Err(SourceError::Invalid)),
            "{input}"
        );
    }
}

#[test]
fn public_looking_input_cannot_change_the_lookup_or_smuggle_an_endpoint() {
    for host in [
        "x.local.",
        "a.LoCaLhOsT",
        "a.b.ONION.",
        "a.b..",
        ".a.b",
        "x.invalid#",
        "x.invalid:1024",
        "x.invalid\0",
        "a b.invalid",
        "x.invalid\n",
        "127.0.0.1.",
        "1.2.3",
        "127.1.",
        "0177.0.0.1",
        "0x7f.0.0.1",
        "2130706433",
        "a.0X7f",
        "bad%2einvalid",
        "a.invalid\\x",
        "私.invalid",
        "x.-invalid",
        "x.invalid-",
        "_service.invalid",
        "[::ffff:11.0.0.1]",
        "udp:host.invalid",
        "host.invalid?x",
    ] {
        assert!(
            matches!(
                Bootstrap::new(&[&format!("{host}:6881")]),
                Err(SourceError::Invalid)
            ),
            "{host:?}"
        );
    }
    let label = "a".repeat(63);
    let domain = format!("{label}.{label}.{label}.{}", "b".repeat(61));
    assert_eq!(domain.len(), 253);
    assert!(Bootstrap::new(&[&format!("{domain}.:65535")]).is_ok());
    for name in [format!("{domain}x"), format!("{label}x.invalid")] {
        assert!(matches!(
            Bootstrap::new(&[&format!("{name}:6881")]),
            Err(SourceError::Invalid)
        ));
    }
}
