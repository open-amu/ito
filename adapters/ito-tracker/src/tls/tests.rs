//! An isolated TLS peer verifies the hostname, trust and lifetime boundaries
//! without installing a root or changing process-wide verifier settings.

use super::*;
use crate::{Endpoint, TrackerProtocol::Https, tests::sample};
use rcgen::{CertificateParams, KeyPair, date_time_ymd};
use rustls::{RootCertStore, ServerConfig, ServerConnection};
use std::{io, time::Duration};

mod failures;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod platform;

#[cfg(not(windows))]
pub(super) use failures::TrustUnavailable;

const HOST: &str = "tracker.invalid";

struct Peer(ServerConnection);

impl Write for Peer {
    fn write(&mut self, mut data: &[u8]) -> io::Result<usize> {
        let n = self.0.read_tls(&mut data)?;
        self.0.process_new_packets().map_err(io::Error::other)?;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Peer {
    fn read(&mut self, mut data: &mut [u8]) -> io::Result<usize> {
        self.0.write_tls(&mut data)
    }
}

fn fixture(trust: bool, expired: bool) -> (Arc<ClientConfig>, Peer) {
    let mut params = CertificateParams::new(vec![HOST.to_owned()]).expect("params");
    if expired {
        params.not_after = date_time_ymd(2001, 1, 1);
    }
    let key = KeyPair::generate().expect("key");
    let cert = params.self_signed(&key).expect("leaf");
    let mut roots = RootCertStore::empty();
    if trust {
        roots.add(cert.der().clone()).expect("local root");
    }
    let client = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(client), peer(&cert, &key))
}

fn peer(cert: &rcgen::Certificate, key: &KeyPair) -> Peer {
    let server = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .expect("config");
    Peer(ServerConnection::new(Arc::new(server)).expect("peer"))
}

#[test]
fn only_the_authenticated_origin_receives_application_bytes() {
    let (config, mut peer) = fixture(true, false);
    let mut conn = connect(config, HOST, &mut peer).expect("authenticated");
    assert_eq!(peer.0.server_name(), Some(HOST));
    let mut wire = rustls::Stream::new(&mut conn, &mut peer);
    wire.write_all(b"passkey").expect("write");
    wire.flush().expect("flush");
    let mut output = [0; 7];
    peer.0.reader().read_exact(&mut output).expect("delivered");
    assert_eq!(&output, b"passkey");
}

#[test]
fn no_announce_after_hostname_chain_or_time_failure() {
    for (host, trust, expired) in [
        ("other.invalid", true, false),
        ("8.8.8.8", true, false),
        (HOST, false, false),
        (HOST, true, true),
    ] {
        let (config, mut peer) = fixture(trust, expired);
        assert!(connect(config, host, &mut peer).is_err());
        assert!(!matches!(peer.0.reader().read(&mut [0;128]),Ok(n) if n > 0));
    }
}

// The fixture trust store above accepts this leaf. The real platform
// verifier must independently reject it without releasing an announce.
#[cfg(not(target_os = "android"))]
#[test]
fn platform_refuses_an_untrusted_tracker_before_announce() {
    let (_, mut peer) = fixture(true, false);
    let client = Client::new(Duration::from_secs(3))
        .expect("client")
        .with_platform_tls()
        .expect("platform verifier");
    let config = client.tls.expect("enabled");
    assert_eq!(
        connect(config, HOST, &mut peer).err(),
        Some(TrackerError::Forbidden)
    );
    assert_eq!(peer.0.server_name(), Some(HOST));
    let mut output = [0; 1];
    assert!(!matches!(peer.0.reader().read(&mut output), Ok(n) if n > 0));
}

#[test]
fn platform_tls_is_explicit_and_never_falls_back_to_plaintext() {
    let client = Client::new(Duration::from_secs(3)).expect("client");
    let url = "https://tracker.invalid/path";
    assert_eq!(
        client.announce(url, &sample(Https), &|| true).err(),
        Some(TrackerError::Forbidden)
    );
    assert_eq!(
        client.announce(url, &sample(Https), &|| false).err(),
        Some(TrackerError::Cancelled)
    );
    #[cfg(not(target_os = "android"))]
    {
        let client = client.with_platform_tls().expect("platform");
        assert_eq!(
            client.announce(url, &sample(Https), &|| true).err(),
            Some(TrackerError::Unavailable)
        );
        assert!(!client.tls.expect("enabled").enable_early_data);
    }
    let ip = Endpoint::parse("https://8.8.8.8", Https).expect("url");
    assert_eq!(
        ip.resolve(None).expect("literal").expect("address").port(),
        443
    );
    for bad in [
        "http://8.8.8.8",
        "https://8.8.8.8:80",
        "https://8.8.8.8:22",
        "https://user@8.8.8.8",
    ] {
        assert!(Endpoint::parse(bad, Https).is_err());
    }
}

#[cfg(not(target_os = "android"))]
#[test]
fn direct_keeps_platform_trust_and_only_windows_changes_it_for_a_proxy() {
    let client = Client::new(Duration::from_secs(3))
        .expect("client")
        .with_platform_tls()
        .expect("TLS");
    let direct = client.https_config().expect("direct");
    assert!(Arc::ptr_eq(&direct, client.tls.as_ref().expect("platform")));
    let client = client.with_proxy(crate::ProxyEndpoint::new(1080).expect("proxy"));
    let proxied = client.https_config().expect("proxy trust");
    assert_eq!(Arc::ptr_eq(&direct, &proxied), !cfg!(windows));
    assert_eq!(direct.alpn_protocols, proxied.alpn_protocols);
    assert!(!proxied.enable_early_data);
    assert!(Arc::ptr_eq(&proxied, &client.https_config().expect("next")));
}

#[cfg(windows)]
#[test]
fn proxy_setup_failure_refuses_https_without_falling_back() {
    let proxy = crate::ProxyEndpoint::new(1080).expect("proxy");
    let client = Client::new(Duration::from_secs(3))
        .expect("client")
        .with_platform_tls()
        .expect("TLS")
        .with_proxy(proxy);
    client
        .proxy_tls
        .set(Err(TrackerError::TrustUnavailable))
        .expect("uninitialized");
    assert_eq!(
        client.https_config().err(),
        Some(TrackerError::TrustUnavailable)
    );
    let client = client.with_platform_tls().expect("new TLS configuration");
    assert!(client.https_config().is_ok());
}

#[cfg(target_os = "android")]
#[test]
fn an_android_client_without_context_cannot_inherit_another_profiles_trust() {
    let client = Client::new(Duration::from_secs(1))
        .expect("timeout")
        .with_profile_tls(None);
    assert_eq!(
        client.https_config().err(),
        Some(TrackerError::TrustUnavailable)
    );
}
