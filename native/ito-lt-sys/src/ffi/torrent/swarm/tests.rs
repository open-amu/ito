//! Invalid byte counters, rates and authority flags never confer sharing rights.

use super::{NativeError, Swarm, decode};
use core::mem::{offset_of, size_of};

#[test]
fn swarm_layout_follows_the_public_c_record() {
    assert_eq!(size_of::<Swarm>(), 64);
    assert_eq!(offset_of!(Swarm, eligible), 32);
    assert_eq!(offset_of!(Swarm, upload_limit), 48);
    assert_eq!(offset_of!(Swarm, accepted_bytes), 56);
}

#[test]
fn impossible_or_unbounded_observations_are_protocol_errors() {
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
    ] {
        assert_eq!(decode(invalid), Err(NativeError::Protocol));
    }
}
