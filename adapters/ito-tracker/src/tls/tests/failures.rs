//! Exercise the rustls handshake with a failing verifier before any
//! application bytes can leave the client.

use super::*;
#[cfg(windows)]
use ito_wintrust_sys::TrustUnavailable;
use rustls::{
    DigitallySignedStruct, Error, OtherError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{GetRandomFailed, SecureRandom},
    pki_types::{CertificateDer, UnixTime},
};

// The Windows adapter is available only on Windows. Use a distinct error
// of the same shape to exercise rustls wrapping on other hosts.
#[cfg(not(windows))]
#[derive(Debug)]
pub(in crate::tls) struct TrustUnavailable;

#[cfg(not(windows))]
impl std::fmt::Display for TrustUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("trust unavailable")
    }
}

#[cfg(not(windows))]
impl std::error::Error for TrustUnavailable {}

#[derive(Debug)]
struct Reject(Error);

impl ServerCertVerifier for Reject {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, Error> {
        Err(self.0.clone())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, Error> {
        unreachable!("certificate verification failed")
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, Error> {
        unreachable!("certificate verification failed")
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[test]
fn only_local_verifier_setup_failure_preserves_the_private_site() {
    let mut request = sample(Https);
    request.privacy = ito_domain::SourcePrivacy::Private;
    for (cause, expected) in [
        (
            Error::General("trust unavailable".into()),
            TrackerError::Unavailable,
        ),
        (
            Error::Other(OtherError(Arc::new(io::Error::other("trust unavailable")))),
            TrackerError::Unavailable,
        ),
        (
            Error::Other(OtherError(Arc::new(TrustUnavailable))),
            TrackerError::TrustUnavailable,
        ),
    ] {
        let (mut config, mut peer) = fixture(true, false);
        Arc::make_mut(&mut config)
            .dangerous()
            .set_certificate_verifier(Arc::new(Reject(cause)));
        let error = connect(config, HOST, &mut peer).expect_err("handshake fails");
        assert_eq!(peer.0.server_name(), Some(HOST));
        assert!(!matches!(peer.0.reader().read(&mut [0; 1]), Ok(n) if n > 0));
        assert_eq!(crate::site_error(&request, error), expected);
    }
}

#[derive(Debug)]
struct NoRandom;

impl SecureRandom for NoRandom {
    fn fill(&self, _: &mut [u8]) -> std::result::Result<(), GetRandomFailed> {
        Err(GetRandomFailed)
    }
}

#[test]
fn local_tls_setup_failure_keeps_the_site_before_the_first_handshake_byte() {
    let mut crypto = provider();
    Arc::make_mut(&mut crypto).secure_random = &NoRandom;
    let config = ClientConfig::builder_with_provider(crypto)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(RootCertStore::empty())
        .with_no_client_auth();
    let (_, mut peer) = fixture(true, false);
    assert_eq!(
        connect(Arc::new(config), HOST, &mut peer).err(),
        Some(TrackerError::RouteUnavailable)
    );
    assert_eq!(peer.0.server_name(), None);
}
