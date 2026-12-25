//! Discovery cannot grant a second topic, a new port or a larger budget.

use super::{DriverError, LoopbackSwarm, MAX_PEERS, tracker::response};

fn reply(body: &[u8]) -> Vec<u8> {
    let mut output = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    output.extend_from_slice(body);
    output
}

#[test]
fn only_explicit_unique_seed_ports_and_positive_native_rates_are_admissible() {
    let ports = [1, 2, 3, 4, 5, 6, 7, u16::MAX, 9];
    let maximum = ito_domain::NetworkLimits::MAX_SESSION_RATE;
    assert!(LoopbackSwarm::new(&ports[..MAX_PEERS], maximum, maximum).is_ok());
    for input in [&ports[..0], &[0], &[1, 1], &ports] {
        assert!(matches!(
            LoopbackSwarm::new(input, 1, 1),
            Err(DriverError::Invalid)
        ));
    }
    for rate in [0, maximum + 1] {
        assert!(LoopbackSwarm::new(&[1], rate, 1).is_err());
        assert!(LoopbackSwarm::new(&[1], 1, rate).is_err());
    }
}

#[test]
fn discovery_narrows_ports_and_binds_the_registration_to_the_announced_topic() {
    let permit = || LoopbackSwarm::new(&[5001, 5002], 1, 1).expect("bounded permit");
    let ports =
        response(&reply(b"d8:intervali30e5:peers6:\x7f\x00\x00\x01\x13\x8ae")).expect("peer");
    let scoped = permit().restrict([0xab; 20], &ports).expect("subset");
    assert_eq!(scoped.ports.len(), 1);
    assert_eq!(scoped.ports[0].get(), 5002);
    for (prefix, bytes) in [("btih:", 20), ("btmh:1220", 32)] {
        let magnet = format!("magnet:?xt=urn:{prefix}{}", "AB".repeat(bytes));
        assert_eq!(scoped.check_topic(&magnet), Ok(()));
        for suffix in [
            "AB",
            "&tr=http://tracker.invalid/secret",
            "&x.pe=192.0.2.1:1",
        ] {
            assert_eq!(
                scoped.check_topic(&format!("{magnet}{suffix}")),
                Err(DriverError::Invalid)
            );
        }
        assert_eq!(
            scoped.check_topic(&magnet.replace('A', "0")),
            Err(DriverError::Unauthorized)
        );
    }
    assert!(matches!(
        permit().restrict([0; 20], &[5002, 5003]),
        Err(DriverError::Unauthorized)
    ));
    assert!(permit().restrict([0; 20], &[5002, 5002]).is_err());
}

#[test]
fn only_complete_bounded_compact_loopback_responses_reach_the_port_filter() {
    let valid = reply(b"d8:intervali30e5:peers6:\x7f\0\0\x01\x13\x89e");
    for n in 0..valid.len() {
        assert!(response(&valid[..n]).is_err());
    }
    for bytes in [
        b"HTTP/1.1 302 Found\r\nLocation: /\r\n\r\n".as_slice(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
        &reply(b"d8:intervali0e5:peers6:\x7f\0\0\x01\x13\x89e"),
        &reply(b"d8:intervali30e5:peers6:\x7f\0\0\x02\x13\x89e"),
        &reply(b"d8:intervali30e5:peers7:\x7f\0\0\x01\x13\x89e"),
        &reply(b"d8:intervali30e5:peers0:e"),
        &reply(b"d8:intervali30e5:peers6:\x7f\0\0\x01\x13\x89ee"),
        &reply(&[0; 2049]),
    ] {
        assert!(response(bytes).is_err());
    }
}

#[test]
fn only_explicit_local_measurement_permissions_use_plaintext() {
    assert!(!LoopbackSwarm::new(&[1], 1, 1).expect("encrypted").plaintext);
    assert!(
        LoopbackSwarm::plaintext(&[1], 1, 1)
            .expect("plain")
            .plaintext
    );
    assert!(LoopbackSwarm::plaintext(&[1, 1], 1, 1).is_err());
    assert!(LoopbackSwarm::plaintext(&[1], 0, 1).is_err());
    assert!(LoopbackSwarm::plaintext(&[1], 1, 0).is_err());
}
