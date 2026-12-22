//! Origin accounting depends on live evidence, privacy and the applied
//! route. Neither duplicate reports nor a shared address add a second peer.

use super::*;
use NetworkCapability::*;
use NetworkDenial::*;

#[test]
fn explicit_candidates_share_the_dht_privacy_threshold_but_do_not_require_dht() {
    let profile = policy([OutboundTcp].into());
    for (privacy, expected) in [
        (SourcePrivacy::Unknown, Some(Privacy)),
        (SourcePrivacy::DeclaredPublic, None),
        (SourcePrivacy::Private, Some(Privacy)),
        (SourcePrivacy::Public, None),
    ] {
        let effective = profile.evaluate(NetworkContext {
            privacy,
            ..context()
        });
        assert_eq!(effective.denial(Dht), Some(NotRequested));
        assert_eq!(effective.explicit_peer_denial(), expected);
        assert_eq!(
            effective
                .peer_origin(&[PeerOrigin::Explicit], profile.settings())
                .is_some(),
            expected.is_none()
        );
    }
}

#[test]
fn an_explicit_candidate_needs_an_authorized_outbound_peer_transport() {
    let profile = policy([OutboundTcp].into());
    for (c, reason) in [
        (
            NetworkContext {
                source: NetworkCapabilities::NONE,
                ..context()
            },
            Source,
        ),
        (
            NetworkContext {
                user: NetworkCapabilities::NONE,
                ..context()
            },
            User,
        ),
        (
            NetworkContext {
                output_authorized: false,
                ..context()
            },
            Output,
        ),
    ] {
        assert_eq!(profile.evaluate(c).explicit_peer_denial(), Some(reason));
    }
    let no_outbound = policy([Listen, WebSeed, Dht].into()).evaluate(context());
    assert_eq!(
        no_outbound.explicit_peer_denial(),
        Some(RequiresPeerTransport)
    );
    assert_eq!(
        no_outbound.peer_origin(&[PeerOrigin::Dht], no_outbound.settings()),
        None
    );
    let utp = policy([Listen, Utp].into()).evaluate(context());
    assert_eq!(utp.explicit_peer_denial(), None);
    assert_eq!(
        utp.peer_origin(&[PeerOrigin::Explicit], utp.settings()),
        Some(PeerOrigin::Explicit)
    );
}

#[test]
fn accounting_reselects_a_verified_origin_when_a_source_is_revoked() {
    let profile = policy([OutboundTcp, HttpsTracker, Dht, Pex].into());
    let effective = profile.evaluate(context());
    let mut reports = [PeerOrigin::Dht, PeerOrigin::HttpsTracker, PeerOrigin::Dht];
    for _ in 0..reports.len() {
        assert_eq!(
            effective.peer_origin(&reports, profile.settings()),
            Some(PeerOrigin::HttpsTracker)
        );
        assert_eq!(
            effective.peer_origin(&reports, settings([OutboundTcp, Dht].into())),
            Some(PeerOrigin::Dht)
        );
        assert_eq!(
            effective.peer_origin(&reports, settings([OutboundTcp, HttpsTracker].into())),
            Some(PeerOrigin::HttpsTracker)
        );
        assert_eq!(
            effective.peer_origin(&reports, settings([OutboundTcp, Pex].into())),
            None
        );
        assert_eq!(
            effective.peer_origin(&reports, NetworkSettings::CLOSED),
            None
        );
        reports.rotate_left(1);
    }
    let private = profile.evaluate(NetworkContext {
        privacy: SourcePrivacy::Private,
        ..context()
    });
    assert_eq!(
        private.peer_origin(&reports, profile.settings()),
        Some(PeerOrigin::HttpsTracker)
    );
    assert_eq!(
        private.peer_origin(
            &[PeerOrigin::Dht, PeerOrigin::Pex, PeerOrigin::Explicit],
            profile.settings()
        ),
        None
    );
    assert_eq!(effective.peer_origin(&[], profile.settings()), None);
}
