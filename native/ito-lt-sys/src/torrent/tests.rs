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
    assert_eq!(size_of::<Snapshot>(), 56);
    assert_eq!(offset_of!(Snapshot, ingest), 40);
    assert_eq!(offset_of!(Snapshot, transferring), 44);
    assert_eq!(offset_of!(Snapshot, needs_recheck), 48);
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
    for piece_length in [1, 16_383, 16_385, 4_194_305, 32_767 * 16_384] {
        assert!(
            decode(Snapshot {
                piece_length,
                ..good()
            })
            .is_ok()
        );
    }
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
            piece_length: 32_767 * 16_384 + 1,
            ..good()
        },
        Snapshot {
            piece_length: u32::MAX,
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
        Snapshot {
            needs_recheck: 2,
            ..good()
        },
        Snapshot { idle: 2, ..good() },
        Snapshot {
            ingest: 3,
            ..good()
        },
        Snapshot {
            transferring: 2,
            checked: 1,
            priorities: 2,
            ..good()
        },
        Snapshot {
            transferring: 1,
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
fn read_health_survives_both_initial_verification_and_an_alert_gap() {
    for checked in [0, 1] {
        for needs_recheck in [0, 1] {
            let raw = Snapshot {
                file_count: 1,
                piece_length: 16384,
                loss_epoch: 1,
                checked,
                needs_recheck,
                ..Default::default()
            };
            let layout = TorrentLayout::decode(raw, &[File::default()]).expect("valid flags");
            assert_eq!(layout.checked, checked == 1);
            assert_eq!(layout.needs_recheck, needs_recheck == 1);
        }
    }
}

#[test]
fn a_peer_gate_requires_unpaused_confirmation_or_a_fresh_survey() {
    for (checked, paused, priorities, allowed) in [
        (1, 0, 2, true),
        (1, 0, 3, true),
        (1, 0, 0, false),
        (1, 0, 1, false),
        (1, 1, 2, false),
        (0, 0, 2, false),
    ] {
        let raw = Snapshot {
            checked,
            paused,
            priorities,
            loss_epoch: 1,
            transferring: 1,
            file_count: 1,
            piece_length: 16384,
            ..Default::default()
        };
        let state = TorrentLayout::decode(raw, &[File::default()]);
        assert_eq!(
            state.map(|s| s.transferring),
            if allowed {
                Ok(true)
            } else {
                Err(NativeError::Protocol)
            }
        );
    }
}

#[test]
fn invalid_magnets_retire_the_loopback_reservation_without_leaking_generations() {
    let port = core::num::NonZeroU16::new(u16::MAX).expect("valid endpoint");
    for text in ["", "magnet:?", &"x".repeat(4096), &"x".repeat(4097)]
        .into_iter()
        .cycle()
        .take(12)
    {
        let slot = TorrentSlot::reserve_loopback(1, port).expect("reservation");
        assert!(matches!(slot.load_magnet(text), Err(NativeError::Invalid)));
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
