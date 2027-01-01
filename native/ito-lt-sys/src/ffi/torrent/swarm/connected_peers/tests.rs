//! A malformed last row suppresses the whole observation. Text never
//! carries remote diagnostics into a Debug value.

use super::*;
use std::net::SocketAddr;

fn sample() -> Page {
    Page {
        count: LIMIT as u32,
        rows: std::array::from_fn(|index| Peer {
            address: Endpoint::new(SocketAddr::from(([127, 0, 0, 1], 4000 + index as u16)))
                .expect("peer"),
            progress_ppm: 999_999,
            download_bytes_per_second: 231,
            upload_bytes_per_second: 42,
            client_size: 64,
            client: [b'A'; 64],
        }),
    }
}

#[test]
fn every_connection_has_a_row_at_the_desktop_ceiling() {
    let mut page = sample();
    assert!(Transport::outbound_tcp(200, None, None).is_some());
    assert!(Transport::outbound_tcp(201, None, None).is_none());
    page.count = 200;
    assert_eq!(page.decode().expect("full peer list").len(), 200);
    page.count = 201;
    assert_eq!(page.decode(), Err(NativeError::Protocol));
}

#[test]
fn a_bad_last_row_or_overfull_page_never_delivers_a_prefix() {
    let mut page = sample();
    let rows = page.decode().expect("maximum snapshot");
    assert_eq!(rows.len(), LIMIT);
    assert!(rows.iter().all(|row| row.progress_ppm == 999_999
        && row.download_bytes_per_second == 231
        && row.upload_bytes_per_second == 42
        && row.client == "A".repeat(64)));
    page.count = 0;
    assert!(page.decode().expect("empty").is_empty());
    page.count = LIMIT as u32 + 1;
    assert_eq!(page.decode(), Err(NativeError::Protocol));
    let last = LIMIT - 1;
    let valid = page.rows[last];
    page.count = LIMIT as u32;
    for invalid in [
        Peer {
            address: Endpoint::default(),
            ..valid
        },
        Peer {
            progress_ppm: 1_000_001,
            ..valid
        },
        Peer {
            client_size: 65,
            ..valid
        },
        Peer {
            download_bytes_per_second: u32::MAX,
            ..valid
        },
        Peer {
            upload_bytes_per_second: u32::MAX,
            ..valid
        },
    ] {
        page.rows[last] = invalid;
        assert_eq!(page.decode(), Err(NativeError::Protocol));
    }
}

#[test]
fn display_text_is_bounded_and_debug_never_includes_identity() {
    let mut page = sample();
    let ip: SocketAddr = "[2001:4860::12]:9999".parse().expect("IPv6");
    let raw = &mut page.rows[0];
    raw.address = Endpoint::new(ip).expect("peer");
    for (input, expected) in [
        ("libtorrent/2.0.16".as_bytes(), "libtorrent/2.0.16"),
        ("µTorrent".as_bytes(), "µTorrent"),
        (b"bad\r\n", ""),
        (b"https://private.invalid/key", ""),
        (b"\xFF", ""),
    ] {
        raw.client[..input.len()].copy_from_slice(input);
        raw.client_size = input.len() as u32;
        let row = raw.decode().expect("valid peer");
        assert!(row.address == ip);
        assert!(row.client == expected);
        assert!(format!("{row:?}") == "ConnectedPeer { .. }");
    }
}
