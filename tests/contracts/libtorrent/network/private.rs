//! The site's HTTPS grant is bound to verified private metadata. A host
//! assertion can restrict that evidence but cannot make the swarm public.

use super::*;
use ito_domain::NetworkCapability::{HttpTracker, HttpsTracker, UdpTracker};
use ito_ports::network::{TrackerDriver, TrackerError, TrackerProtocol};

fn register(host: &Host, task: &Task, data: Vec<u8>) -> Result<Driver, DriverError> {
    Driver::with_private_trackers(
        task.execution().session,
        host.history,
        task.download(),
        ManifestId::new(71).expect("manifest"),
        data,
        64,
    )
}

#[test]
fn only_the_site_can_introduce_private_peers_and_revocation_hides_identity() {
    let mut metadata = pieces::metadata();
    metadata.truncate(metadata.len() - 2);
    metadata.extend_from_slice(b"7:privatei1eee");
    let trial = Trial::registered(metadata, |host, task, bytes| {
        assert!(matches!(
            register(host, task, pieces::metadata()),
            Err(DriverError::Invalid)
        ));
        wait(|| match register(host, task, bytes.to_vec()) {
            Ok(d) => Some(d),
            Err(DriverError::Pending) => None,
            Err(e) => panic!("registration {e:?}"),
        })
    });
    let driver = &trial.driver;
    assert!(!driver.accepts_network_source(SourcePrivacy::Public));
    assert!(driver.accepts_network_source(SourcePrivacy::Private));
    let key = trial
        .confirm(&[file(1)])
        .latest_selection()
        .expect("confirmed");
    let authorized = NetworkContext {
        driver: Driver::site_capabilities(),
        privacy: SourcePrivacy::Private,
        ..context()
    };
    let limits = NetworkLimits::new(Some(4), Some(100000), Some(200000)).expect("limits");
    let settings = NetworkSettings::new([OutboundTcp, HttpsTracker].into(), limits).expect("site");
    let wider = NetworkSettings::new(
        [OutboundTcp, HttpsTracker, HttpTracker, UdpTracker, Dht].into(),
        limits,
    )
    .expect("requested");
    let settle = |snapshot: &NetworkSnapshot, expected| {
        let worker = trial.host.network().with_drivers(driver);
        let progress = wait(|| {
            let current = worker.prepare(snapshot, trial.binding).expect("binding");
            let reply = worker.drive(&current, authorized).expect("site route");
            (!matches!(reply, Pending(_) | Prepared(_))).then_some(reply)
        });
        assert_eq!(progress, Ready(expected));
        let action = committed(&trial.host, trial.binding);
        observed(driver, &action, expected);
        action
    };
    let action = settle(&configure(&trial.host, wider), settings);
    assert!(driver.tracker_identity(&action, key).is_ok());
    for protocol in [TrackerProtocol::Http, TrackerProtocol::Udp] {
        assert_eq!(
            driver.connect_peers(&action, key, protocol, &[]),
            Err(TrackerError::Forbidden)
        );
    }
    settle(&configure(&trial.host, CLOSED), CLOSED);
    assert!(driver.tracker_identity(&action, key).is_err());
    trial.driver.close().expect("close");
}
