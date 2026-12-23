//! A verifier that rejects every origin would pass the untrusted-peer test.
//! Only the verifier under test sees this temporary issuer.

use super::*;
use rcgen::{
    BasicConstraints, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa, KeyUsagePurpose,
};
use rustls_platform_verifier::Verifier;
use std::time::SystemTime;

const DAY: Duration = Duration::from_secs(86_400);

fn issuer() -> CertifiedIssuer<'static, KeyPair> {
    let mut ca = CertificateParams::default();
    ca.distinguished_name
        .push(DnType::CommonName, "Ito test CA");
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    CertifiedIssuer::self_signed(ca, KeyPair::generate().expect("issuer key")).expect("test CA")
}

fn signed_tracker(ca: &CertifiedIssuer<'_, KeyPair>, expires: SystemTime) -> impl Fn() -> Peer {
    let mut leaf = CertificateParams::new(vec![HOST.to_owned()]).expect("tracker name");
    leaf.distinguished_name.push(DnType::CommonName, HOST);
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.not_before = (expires - 2 * DAY).into();
    leaf.not_after = expires.into();
    let key = KeyPair::generate().expect("tracker key");
    let cert = leaf.signed_by(&key, ca).expect("signed tracker");
    // A fresh connection uses the exact same certificate in the name and trust controls.
    move || peer(&cert, &key)
}

fn platform_config() -> Arc<ClientConfig> {
    Client::new(Duration::from_secs(3))
        .expect("client")
        .with_platform_tls()
        .expect("system TLS")
        .tls
        .expect("enabled")
}

fn assert_rejected(config: Arc<ClientConfig>, name: &str, mut rejected: Peer) {
    assert_eq!(
        connect(config, name, &mut rejected).err(),
        Some(TrackerError::Forbidden)
    );
    assert_eq!(rejected.0.server_name(), Some(name));
    assert!(!matches!(rejected.0.reader().read(&mut [0; 1]), Ok(n) if n > 0));
}

#[test]
fn only_a_current_certificate_for_the_tracker_receives_the_request() {
    const REQUEST: &[u8] = b"GET /announce HTTP/1.1\r\nHost: tracker.invalid\r\n\r\n";
    let ca = issuer();
    let verifier = Verifier::new_with_extra_roots([ca.der().clone()], provider())
        .expect("platform verifier with a temporary issuer");
    let mut config = platform_config();
    Arc::make_mut(&mut config)
        .dangerous()
        .set_certificate_verifier(Arc::new(verifier));
    let now = SystemTime::now();
    let current = signed_tracker(&ca, now + DAY);
    let expired = signed_tracker(&ca, now - DAY);
    let mut origin = current();
    let mut connection = connect(config.clone(), HOST, &mut origin).expect("trusted tracker");
    assert_eq!(origin.0.server_name(), Some(HOST));
    let mut stream = rustls::Stream::new(&mut connection, &mut origin);
    stream.write_all(REQUEST).expect("send request");
    stream.flush().expect("flush");
    let mut received = [0; REQUEST.len()];
    origin
        .0
        .reader()
        .read_exact(&mut received)
        .expect("request");
    assert_eq!(received, REQUEST);

    assert_rejected(config.clone(), "other.invalid", current());
    assert_rejected(config, HOST, expired());
    assert_rejected(platform_config(), HOST, current());
}
