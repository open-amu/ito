//! A numeric CONNECT must leave hostname and trust checks bound to the
//! tracker, even though the TCP peer is always the local proxy.

use super::*;
use crate::TrackerProtocol::Https;
use rustls::{ClientConfig, RootCertStore, ServerConfig, ServerConnection};
const HOST: &str = "tracker.invalid";

#[expect(
    deprecated,
    reason = "Use the same explicit provider as the production transport"
)]
fn fixtures(subject: &str) -> (ClientConfig, ServerConnection) {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let pair = rcgen::generate_simple_self_signed(vec![subject.to_owned()]).expect("fixture");
    let mut roots = RootCertStore::empty();
    roots.add(pair.cert.der().clone()).expect("local trust");
    let client = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![pair.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der()).into(),
        )
        .expect("server");
    (
        client,
        ServerConnection::new(Arc::new(server)).expect("server"),
    )
}

#[test]
fn only_a_certificate_for_the_original_hostname_receives_the_announce() {
    for subject in [HOST, "8.8.8.8", "127.0.0.1"] {
        let (config, mut peer) = fixtures(subject);
        let (listener, endpoint) = local();
        let server = thread::spawn(move || {
            let mut socket = accept(listener);
            greeting(&mut socket);
            socket.write_all(&ACCEPT[..2]).expect("method");
            let mut frame = [0; 10];
            socket.read_exact(&mut frame).expect("numeric address");
            assert_eq!(frame, [5, 1, 0, 1, 8, 8, 8, 8, 1, 187]);
            socket.write_all(&ACCEPT[2..]).expect("tunnel");
            while peer.is_handshaking() {
                if peer.complete_io(&mut socket).is_err() {
                    assert_ne!(subject, HOST);
                    assert!(!matches!(peer.reader().read(&mut [0;8]),Ok(n) if n>0));
                    return;
                }
            }
            assert_eq!(subject, HOST);
            assert_eq!(peer.server_name(), Some(HOST));
            let mut wire = rustls::Stream::new(&mut peer, &mut socket);
            let mut request = [0; 5];
            wire.read_exact(&mut request).expect("HTTP request");
            assert_eq!(&request, b"GET /");
            let body = b"d8:intervali1800e5:peers0:e";
            write!(
                wire,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .expect("header");
            wire.write_all(body).expect("body");
            wire.flush().expect("flush");
        });
        let mut client = Client::new(Duration::from_secs(5))
            .expect("client")
            .with_resolver(Arc::new(Cache(false)))
            .with_proxy(endpoint);
        client.tls = Some(Arc::new(config));
        let mut request = sample(Https);
        request.proxy = Some(endpoint);
        let result = client.announce("https://tracker.invalid/announce", &request, &|| true);
        server.join().expect("server");
        if subject == HOST {
            assert_eq!(result.expect("trusted tracker").interval, 1800);
        } else {
            assert_eq!(result.err(), Some(TrackerError::Forbidden));
        }
    }
}
