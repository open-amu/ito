//! A numeric CONNECT must leave hostname and trust checks bound to the
//! tracker, even though the TCP peer is always the local proxy.

#[cfg(windows)]
mod windows;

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
    let client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    (client, server(pair.cert, &pair.signing_key))
}

#[expect(
    deprecated,
    reason = "Use the same explicit provider as the production transport"
)]
fn server(cert: rcgen::Certificate, key: &rcgen::KeyPair) -> ServerConnection {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .expect("server");
    ServerConnection::new(Arc::new(server)).expect("server")
}

fn tunnel(listener: TcpListener) -> TcpStream {
    connect_reply(listener, &ACCEPT[2..])
}

fn connect_reply(listener: TcpListener, reply: &[u8]) -> TcpStream {
    let mut socket = accept(listener);
    greeting(&mut socket);
    socket.write_all(&ACCEPT[..2]).expect("method");
    let mut frame = [0; 10];
    socket.read_exact(&mut frame).expect("numeric address");
    assert_eq!(frame, [5, 1, 0, 1, 8, 8, 8, 8, 1, 187]);
    socket.write_all(reply).expect("proxy reply");
    socket
}

#[cfg(not(target_os = "android"))]
#[test]
fn only_host_unreachable_and_connection_refused_count_against_the_private_tracker() {
    use TrackerError::{Forbidden, Malformed, RouteUnavailable, Unavailable};
    use ito_domain::SourcePrivacy::{Private, Public};

    let mut client = Client::new(Duration::from_secs(5))
        .expect("client")
        .with_resolver(Arc::new(Cache(false)))
        .with_platform_tls()
        .expect("TLS");
    for (reason, private, public) in [
        (1, RouteUnavailable, Unavailable),
        (2, RouteUnavailable, Forbidden),
        (3, RouteUnavailable, Unavailable),
        (4, Unavailable, Unavailable),
        (5, Unavailable, Unavailable),
        (6, RouteUnavailable, Unavailable),
        (7, RouteUnavailable, Unavailable),
        (8, RouteUnavailable, Unavailable),
        (9, RouteUnavailable, Malformed),
    ] {
        for (privacy, expected) in [(Private, private), (Public, public)] {
            let (listener, endpoint) = local();
            let server = thread::spawn(move || {
                let mut reply = ACCEPT;
                reply[3] = reason;
                let mut socket = connect_reply(listener, &reply[2..]);
                let mut bytes = Vec::new();
                let _ = socket.read_to_end(&mut bytes);
                assert!(bytes.is_empty());
            });
            client = client.with_proxy(endpoint);
            let mut request = sample(Https);
            request.proxy = Some(endpoint);
            request.privacy = privacy;
            let result = client.announce("https://tracker.invalid/announce", &request, &|| true);
            server.join().expect("proxy");
            assert_eq!(result.err(), Some(expected), "{privacy:?} REP {reason}");
        }
    }
}

#[test]
fn only_a_certificate_for_the_original_hostname_receives_the_announce() {
    for subject in [HOST, "8.8.8.8", "127.0.0.1"] {
        let (config, mut peer) = fixtures(subject);
        let (listener, endpoint) = local();
        let server = thread::spawn(move || {
            let mut socket = tunnel(listener);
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
        let fixture = Arc::new(config);
        #[cfg(windows)]
        client.proxy_tls.set(Ok(fixture.clone())).expect("fixture");
        client.tls = Ok(fixture);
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
