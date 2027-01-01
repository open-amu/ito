//! Invalid byte counters, rates and authority flags never confer sharing rights.

use super::{NativeError, Swarm, decode};
use core::mem::{offset_of, size_of};

#[test]
fn swarm_layout_follows_the_public_c_record() {
    assert_eq!(size_of::<Swarm>(), 72);
    assert_eq!(offset_of!(Swarm, eligible), 32);
    assert_eq!(offset_of!(Swarm, upload_limit), 48);
    assert_eq!(offset_of!(Swarm, accepted_bytes), 56);
    assert_eq!(offset_of!(Swarm, pex_peers), 64);
}

#[test]
fn only_outgoing_connections_can_supply_pex() {
    let sample = |pex_peers| Swarm {
        plaintext_peers: 3,
        incoming_peers: 1,
        pex_peers,
        download_limit: 1,
        upload_limit: 1,
        ..Default::default()
    };
    for count in 0..=2 {
        let status = decode(sample(count)).expect("negotiated subset");
        assert_eq!(status.pex_peers, count);
    }
    for excess in [3, u32::MAX] {
        assert_eq!(decode(sample(excess)), Err(NativeError::Protocol));
    }
}

#[test]
fn impossible_or_ambiguous_observations_are_protocol_errors() {
    let accepted = || Swarm {
        encrypted_peers: 1,
        incoming_peers: 1,
        upload_enabled: 1,
        eligible: 1,
        upload_pending: 32,
        listen_port: u16::MAX.into(),
        download_limit: 1,
        upload_limit: crate::Transport::MAX_RATE,
        ..Default::default()
    };
    let status = decode(accepted()).expect("valid bounded observation");
    assert!(status.eligible && status.upload_enabled);
    let unlimited = decode(Swarm {
        download_limit: 0x8000_0000,
        upload_limit: 0x8000_0000,
        ..accepted()
    })
    .expect("explicit unlimited directions");
    assert_eq!(
        (unlimited.download_limit, unlimited.upload_limit),
        (None, None)
    );
    let plaintext = Swarm {
        plaintext_peers: 1,
        encrypted_peers: 0,
        accepted_bytes: 37,
        ..accepted()
    };
    assert_eq!(decode(plaintext).expect("plain swarm").accepted_bytes, 37);
    for invalid in [
        Swarm {
            plaintext_peers: 1,
            ..accepted()
        },
        Swarm {
            plaintext_peers: u32::MAX,
            ..accepted()
        },
        Swarm {
            incoming_peers: 2,
            ..accepted()
        },
        Swarm {
            upload_pending: 33,
            ..accepted()
        },
        Swarm {
            upload_enabled: 0,
            ..accepted()
        },
        Swarm {
            upload_enabled: 2,
            ..accepted()
        },
        Swarm {
            upload_fault: 1,
            ..accepted()
        },
        Swarm {
            eligible: 2,
            ..accepted()
        },
        Swarm {
            listen_port: 65536,
            ..accepted()
        },
        Swarm {
            download_limit: 0,
            ..accepted()
        },
        Swarm {
            upload_limit: crate::Transport::MAX_RATE + 1,
            ..accepted()
        },
        Swarm {
            download_limit: 0x8000_0000,
            upload_limit: 0,
            ..accepted()
        },
        Swarm {
            download_limit: u32::MAX,
            upload_limit: 0x8000_0000,
            ..accepted()
        },
    ] {
        assert_eq!(decode(invalid), Err(NativeError::Protocol));
    }
}
