//! Use the public client and an incomplete chain. An online verifier tries
//! the loopback issuer URL even though the tracker itself is behind SOCKS5.

use super::*;
use rcgen::{CertificateParams, CertifiedIssuer, CustomExtension, DnType, KeyPair};

fn missing_issuer(url: String) -> ServerConnection {
    let mut ca = CertificateParams::default();
    ca.distinguished_name
        .push(DnType::CommonName, "Ito absent issuer");
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
    let issuer =
        CertifiedIssuer::self_signed(ca, KeyPair::generate().expect("CA key")).expect("issuer");
    let mut leaf = CertificateParams::new(vec![HOST.into()]).expect("tracker name");
    // RFC 5280 section 4.2.2.1, one id-ad-caIssuers URI with short DER lengths.
    let len = u8::try_from(url.len()).expect("local URL");
    assert!(len < 114);
    let mut aia = vec![0x30, len + 14, 0x30, len + 12];
    aia.extend_from_slice(b"\x06\x08\x2b\x06\x01\x05\x05\x07\x30\x02\x86");
    aia.push(len);
    aia.extend_from_slice(url.as_bytes());
    leaf.custom_extensions
        .push(CustomExtension::from_oid_content(
            &[1, 3, 6, 1, 5, 5, 7, 1, 1],
            aia,
        ));
    let key = KeyPair::generate().expect("leaf key");
    let cert = leaf.signed_by(&key, &issuer).expect("tracker certificate");
    server(cert, &key)
}

#[test]
fn proxy_uses_cache_only_trust_in_either_builder_order() {
    for proxy_first in [false, true] {
        let (listener, endpoint) = local();
        let (issuer, _) = local();
        let address = issuer.local_addr().expect("issuer");
        let mut peer = missing_issuer(format!("http://{address}/issuer.cer"));
        let server = thread::spawn(move || {
            let mut socket = tunnel(listener);
            while peer.is_handshaking() {
                if peer.complete_io(&mut socket).is_err() {
                    break;
                }
            }
            assert_eq!(peer.server_name(), Some(HOST));
            assert!(peer.is_handshaking());
            assert!(!matches!(peer.reader().read(&mut [0; 1]), Ok(n) if n > 0));
        });
        let client = Client::new(Duration::from_secs(15))
            .expect("client")
            .with_resolver(Arc::new(Cache(false)));
        let client = if proxy_first {
            client
                .with_proxy(endpoint)
                .with_platform_tls()
                .expect("trust")
        } else {
            client
                .with_platform_tls()
                .expect("trust")
                .with_proxy(endpoint)
        };
        let mut request = sample(Https);
        request.proxy = Some(endpoint);
        let result = client.announce("https://tracker.invalid/announce", &request, &|| true);
        server.join().expect("proxy");
        assert_eq!(
            issuer.accept().expect_err("no issuer request").kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(result.err(), Some(TrackerError::Forbidden));
    }
}
