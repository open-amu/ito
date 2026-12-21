//! Reject malformed layouts and ensure failed loads do not exhaust the registry.

use super::*;
use crate::ffi::torrent::{Request, Snapshot};
use core::mem::{offset_of, size_of};

#[test]
fn records_follow_the_public_c_layout() {
    assert_eq!(size_of::<File>(), 16);
    assert_eq!(offset_of!(File, enabled), 12);
    assert_eq!(size_of::<Request>(), 24);
    assert_eq!(offset_of!(Request, length), 20);
    assert_eq!(size_of::<Snapshot>(), 48);
    assert_eq!(offset_of!(Snapshot, ingest), 40);
}

#[test]
fn a_partial_or_malformed_readback_is_never_confirmation() {
    let good = || Snapshot {
        file_count: 1,
        piece_length: 16384,
        ..Default::default()
    };
    let decode = |s| TorrentLayout::decode(s, &[File::default()]);
    assert!(decode(good()).is_ok());
    for raw in [
        Snapshot {
            file_count: 2,
            ..good()
        },
        Snapshot {
            file_count: 0,
            ..good()
        },
        Snapshot {
            piece_length: 0,
            ..good()
        },
        Snapshot {
            piece_length: 16385,
            ..good()
        },
        Snapshot {
            piece_length: 4194305,
            ..good()
        },
        Snapshot {
            priorities: 3,
            ..good()
        },
        Snapshot {
            priorities: 4,
            ..good()
        },
        Snapshot {
            paused: 2,
            ..good()
        },
        Snapshot {
            checked: 2,
            ..good()
        },
        Snapshot { idle: 2, ..good() },
        Snapshot {
            ingest: 3,
            ..good()
        },
        Snapshot {
            reserved: 1,
            ..good()
        },
    ] {
        assert_eq!(decode(raw), Err(NativeError::Protocol));
    }
    for file in [
        File {
            enabled: 2,
            ..Default::default()
        },
        File {
            padding: 2,
            ..Default::default()
        },
    ] {
        assert_eq!(
            TorrentLayout::decode(good(), &[file]),
            Err(NativeError::Protocol)
        );
    }
}

#[test]
fn invalid_metadata_never_consumes_a_slot_permanently() {
    for limit in [0, 1025, usize::MAX] {
        assert!(matches!(
            TorrentSession::open(limit, b"de"),
            Err(NativeError::Invalid)
        ));
    }
    for metadata in [vec![], vec![0; 4194305]] {
        assert!(matches!(
            TorrentSession::open(1, &metadata),
            Err(NativeError::Invalid)
        ));
    }
    for _ in 0..10 {
        assert!(matches!(
            TorrentSession::open(1024, b"de"),
            Err(NativeError::Invalid)
        ));
    }
}
