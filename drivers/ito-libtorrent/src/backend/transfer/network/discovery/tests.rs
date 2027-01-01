//! A permit has only a wire topic. This never authorizes a file or
//! changes the identity used to register the writer.

use super::*;
use crate::DhtStatus;

#[test]
fn the_first_announcement_and_the_lookup_use_one_topic_until_withdrawal() {
    let service = DiscoveryConfig::pending();
    let mut discovery = Discovery::default();
    let caps = [NetworkCapability::Dht, NetworkCapability::OutboundTcp].into();
    let mut hash = [7; 32];
    hash[..20].fill(3);
    for (content, topic) in [
        (ContentId::V1([1; 20]), [1; 20]),
        (
            ContentId::Hybrid {
                v1: [2; 20],
                v2: hash,
            },
            [2; 20],
        ),
        (ContentId::V2(hash), [3; 20]),
    ] {
        for _ in 0..2 {
            assert_eq!(
                discovery.activate(caps, Some((&service, content)), None),
                Ok(())
            );
            assert_eq!(discovery.topic, Some(topic));
            assert_eq!(discovery.permits.len(), 1);
            assert_eq!(service.family_status(false), Some(DhtStatus::Waiting));
        }
        for _ in 0..2 {
            assert_eq!(discovery.stop(), Ok(()));
            assert_eq!(service.family_status(false), None);
            assert_eq!(discovery.topic, None);
        }
    }
}
