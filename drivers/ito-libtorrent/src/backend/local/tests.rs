//! Unverified interfaces and incomplete datagrams must not become peers.

use super::*;
use datagram::{MAX_BYTES, announcement, port};

const TOPIC: [u8; 20] = [0xaf; 20];
const LOCAL: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 1);
const NEAR: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 2);

#[test]
fn only_a_wholly_private_host_range_and_nonzero_grant_can_open() {
    let open = |local, topic, port| {
        LocalDiscovery::open(
            local,
            24,
            topic,
            port,
            #[cfg(windows)]
            std::num::NonZeroU32::MIN,
        )
    };
    for local in [
        "0.0.0.0",
        "10.0.0.0",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.1.1",
        "172.15.1.2",
        "172.32.0.1",
        "192.0.2.12",
        "192.168.253.255",
        "223.1.1.1",
        "239.192.152.143",
        "255.255.255.255",
    ] {
        let denied = open(local.parse().expect("IPv4"), TOPIC, 1024);
        assert!(matches!(denied, Err(DriverError::Unauthorized)));
    }
    for prefix in [0, 1, 15, 31, 32, 33, 255] {
        assert!(Subnet::new(LOCAL, prefix).is_err());
    }
    for (address, prefix) in [
        ("10.1.2.3", 8),
        ("172.16.0.1", 12),
        ("192.168.0.1", 16),
        ("192.168.0.1", 30),
    ] {
        let ip = address.parse().expect("private");
        assert!(Subnet::new(ip, prefix).is_ok());
    }
    assert!(matches!(
        open(LOCAL, [0; 20], 1024),
        Err(DriverError::Invalid)
    ));
    assert!(matches!(
        open(LOCAL, TOPIC, 1023),
        Err(DriverError::Invalid)
    ));
}

#[test]
fn source_filter_rejects_self_broadcast_cross_subnet_and_low_ports() {
    let subnet = Subnet::new(LOCAL, 24).expect("grant");
    for source in [
        "10.2.3.4",
        "192.168.253.0",
        "192.168.253.1",
        "192.168.253.255",
        "192.168.252.3",
        "192.168.254.2",
        "127.0.0.1",
        "12.0.0.1",
        "239.192.152.143",
    ] {
        assert!(!subnet.accepts(SocketAddrV4::new(source.parse().expect("source"), 6771)));
    }
    for candidate in [0, 1023, 1024, 6771, u16::MAX] {
        assert_eq!(
            subnet.accepts(SocketAddrV4::new(NEAR, candidate)),
            candidate >= 1024
        );
    }
}

#[test]
fn one_binding_accepts_the_matching_topic_only_and_requires_an_unambiguous_port() {
    let message = announcement(&TOPIC, 1024);
    assert_eq!(port(message.as_bytes(), &TOPIC), Some(1024));
    assert_eq!(port(message.as_bytes(), &[1; 20]), None);
    let upper = announcement(&TOPIC, u16::MAX);
    assert_eq!(port(upper.as_bytes(), &TOPIC), Some(u16::MAX));
    let multi = message
        .replace(
            "Infohash:",
            &format!("Cookie: ab13\r\nInfohash: {}\r\ninfohash:", "01".repeat(20)),
        )
        .replace("AF", "af");
    assert_eq!(port(multi.as_bytes(), &TOPIC), Some(1024));
    assert_eq!(port(multi.as_bytes(), &[1; 20]), Some(1024));
    assert_eq!(port(multi.as_bytes(), &[2; 20]), None);
    for invalid in [
        message.replace("BT-SEARCH", "GET"),
        message.replace("HTTP/1.1", "HTTP/1.0"),
        message.replace("239.192.152.143", "127.0.0.1"),
        message.replace("6771", "6772"),
        message.replace("Host:", "Host: 239.192.152.143:6771\r\nhost:"),
        message.replace("Port:", "Port: 2048\r\npOrT:"),
        message.replace("Port:", "Other:"),
        message.replace("1024", "1023"),
        message.replace("1024", "65536"),
        message.replace("1024", "+1024"),
        message.replace("1024", "1024\0"),
        message.replace("AF", "+1"),
        multi.replace("01010101", "010101"),
        message.replace("\r\n", "\n"),
        message.trim_end().to_owned(),
        message.repeat(2),
    ] {
        assert_eq!(port(invalid.as_bytes(), &TOPIC), None);
    }
}

#[test]
fn a_valid_datagram_at_the_limit_is_never_accepted_as_a_truncated_prefix() {
    let base = announcement(&TOPIC, 1024).replace("Port:", "X: \r\nPort:");
    let padding = MAX_BYTES - base.len();
    for size in [padding, padding + 1] {
        let packet = base.replace("X: ", &format!("X: {}", "a".repeat(size)));
        assert_eq!(
            port(packet.as_bytes(), &TOPIC),
            (size == padding).then_some(1024)
        );
    }
}

#[cfg(target_os = "linux")]
mod isolated;

#[test]
fn discarded_packets_spend_one_slot_each_and_would_block_ends_the_round() {
    let subnet = Subnet::new(LOCAL, 24).expect("private grant");
    let mut reads = 0;
    let mut receive = |buffer: &mut [u8]| {
        reads += 1;
        if reads < POLL_LIMIT {
            return Ok(None);
        }
        if reads > POLL_LIMIT {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let packet = announcement(&TOPIC, 4321);
        buffer[..packet.len()].copy_from_slice(packet.as_bytes());
        Ok(Some((packet.len(), SocketAddrV4::new(NEAR, 6771))))
    };
    assert_eq!(
        suggestions(&subnet, &TOPIC, &mut receive),
        Ok(vec![SocketAddrV4::new(NEAR, 4321)])
    );
    assert_eq!(reads, POLL_LIMIT);
    let mut empty_reads = 0;
    let empty = suggestions(&subnet, &TOPIC, |_| {
        empty_reads += 1;
        Err(std::io::ErrorKind::WouldBlock.into())
    });
    assert_eq!(empty, Ok(Vec::new()));
    assert_eq!(empty_reads, 1);
    let failed = suggestions(&subnet, &TOPIC, |_| {
        Err(std::io::ErrorKind::InvalidData.into())
    });
    assert_eq!(failed, Err(DriverError::Native));
}
