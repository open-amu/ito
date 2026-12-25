//! Only the verifier under test trusts the temporary root. A missing
//! intermediate must fail before a complete chain can warm any caches.

mod retrieval;

use crate::verification::Verifier;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use rustls::{
    CertificateError, Error,
    client::danger::ServerCertVerifier,
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

const HOST: &str = "tracker.invalid";
const DAY: Duration = Duration::from_secs(86_400);

#[expect(
    deprecated,
    reason = "Use the same explicit ring provider as the tracker"
)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn authority(name: &str, depth: u8) -> CertificateParams {
    let mut ca = CertificateParams::default();
    ca.distinguished_name.push(DnType::CommonName, name);
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(depth));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca
}

struct Chain {
    root: CertifiedIssuer<'static, KeyPair>,
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl Chain {
    fn new() -> Self {
        let root = CertifiedIssuer::self_signed(
            authority("Ito temporary root", 1),
            KeyPair::generate().expect("root key"),
        )
        .expect("temporary root");
        let mut intermediate = authority("Ito temporary issuer", 0);
        intermediate.use_authority_key_identifier_extension = true;
        let issuer = CertifiedIssuer::signed_by(
            intermediate,
            KeyPair::generate().expect("issuer key"),
            &root,
        )
        .expect("intermediate");
        Self { root, issuer }
    }

    fn verifier(&self) -> Verifier {
        Verifier::new_with_extra_roots([self.root.der().clone()], provider())
            .expect("in-memory trust anchor")
    }

    fn leaf(
        &self,
        expires: SystemTime,
        configure: impl FnOnce(&mut CertificateParams),
    ) -> CertificateDer<'static> {
        let mut leaf = CertificateParams::new(vec![HOST.to_owned()]).expect("DNS name");
        leaf.distinguished_name.push(DnType::CommonName, HOST);
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf.use_authority_key_identifier_extension = true;
        leaf.not_before = (expires - 2 * DAY).into();
        leaf.not_after = expires.into();
        configure(&mut leaf);
        let key = KeyPair::generate().expect("tracker key");
        leaf.signed_by(&key, &self.issuer)
            .expect("tracker certificate")
            .into()
    }
}

fn verify(
    verifier: &dyn ServerCertVerifier,
    leaf: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    host: &str,
) -> Result<(), Error> {
    let name = ServerName::try_from(host).expect("server name");
    verifier
        .verify_server_cert(leaf, intermediates, &name, &[], UnixTime::now())
        .map(drop)
}

#[test]
fn only_a_current_chain_for_the_original_tracker_is_trusted() {
    let chain = Chain::new();
    let verifier = chain.verifier();
    let now = SystemTime::now();
    let current = chain.leaf(now + DAY, |_| {});
    let expired = chain.leaf(now - DAY, |_| {});
    let issuers = std::slice::from_ref(chain.issuer.der());
    verify(&verifier, &current, issuers, HOST).expect("complete chain");
    assert_eq!(
        verify(&verifier, &current, issuers, "other.invalid"),
        Err(Error::InvalidCertificate(CertificateError::NotValidForName))
    );
    assert_eq!(
        verify(&verifier, &expired, issuers, HOST),
        Err(Error::InvalidCertificate(CertificateError::Expired))
    );
    // Sending a root in the handshake cannot extend system trust.
    let system = crate::cache_only(provider()).expect("system trust");
    let supplied = [chain.issuer.der().clone(), chain.root.der().clone()];
    assert_eq!(
        verify(system.as_ref(), &current, &supplied, HOST),
        Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
    );
}

#[test]
fn revoked_staple_rejects_an_otherwise_trusted_leaf() {
    // These DER fixtures contain only the public issuer, leaf and its issuer-signed
    // response. Crypt32 checks freshness against wall time. Renew before May 2054.
    let root = CertificateDer::from(&include_bytes!("tests/staple/issuer.der")[..]);
    let leaf = CertificateDer::from(&include_bytes!("tests/staple/leaf.der")[..]);
    let revoked = include_bytes!("tests/staple/revoked.ocsp");
    let verifier =
        Verifier::new_with_extra_roots([root.clone()], provider()).expect("temporary issuer");
    let name = ServerName::try_from(HOST).expect("tracker name");
    let now = UnixTime::now();
    verifier
        .verify_server_cert(&leaf, &[], &name, &[], now)
        .expect("trusted without a staple");
    // Production creates a fresh engine per handshake. The test-only extra
    // roots engine also needs a fresh end-certificate cache for this response.
    let verifier = Verifier::new_with_extra_roots([root], provider()).expect("fresh engine");
    assert_eq!(
        verifier
            .verify_server_cert(&leaf, &[], &name, revoked, now)
            .err(),
        Some(Error::InvalidCertificate(CertificateError::Revoked))
    );
}
