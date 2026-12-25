//! Each URL points to a fresh loopback listener. Accept and close any
//! unexpected connection so a regression does not wait for an HTTP timeout.

use super::{Chain, DAY, HOST, provider, verify};
use rcgen::{CrlDistributionPoint, CustomExtension};
use rustls::Error;
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    thread,
    time::SystemTime,
};

fn without_retrieval(check: impl FnOnce(SocketAddr) + Send) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("local URL");
    let address = listener.local_addr().expect("assigned port");
    listener.set_nonblocking(true).expect("observe connections");
    thread::scope(|scope| {
        let worker = scope.spawn(move || check(address));
        let mut contacted = false;
        loop {
            // Check the backlog once more after synchronous verification returns.
            let finished = worker.is_finished();
            match listener.accept() {
                Ok(_) => contacted = true,
                Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
            }
            if finished {
                break;
            }
            thread::yield_now();
        }
        worker.join().expect("certificate verification");
        assert!(!contacted, "the chain engine contacted a certificate URL");
    });
}

// RFC 5280 section 4.2.2.1. A single AccessDescription with a short, ASCII
// uniformResourceIdentifier [6] and either id-ad-ocsp or id-ad-caIssuers.
fn access(method: u8, uri: &str) -> CustomExtension {
    assert!(uri.is_ascii() && uri.len() + 14 < 128);
    let length = u8::try_from(uri.len()).expect("short URI");
    let mut value = vec![0x30, 14 + length, 0x30, 12 + length];
    value.extend_from_slice(&[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 48, method]);
    value.extend_from_slice(&[0x86, length]);
    value.extend_from_slice(uri.as_bytes());
    CustomExtension::from_oid_content(&[1, 3, 6, 1, 5, 5, 7, 1, 1], value)
}

#[test]
fn a_missing_intermediate_is_rejected_without_fetching_the_aia_issuer() {
    without_retrieval(|address| {
        let chain = Chain::new();
        let leaf = chain.leaf(SystemTime::now() + DAY, |params| {
            params
                .custom_extensions
                .push(access(2, &format!("http://{address}/issuer.cer")));
        });
        let system = crate::cache_only(provider()).expect("system trust");
        let verifier = chain.verifier();
        for owner in [system.as_ref(), &verifier] {
            assert!(matches!(
                verify(owner, &leaf, &[], HOST),
                Err(Error::InvalidCertificate(_))
            ));
        }
        verify(
            &verifier,
            &leaf,
            std::slice::from_ref(chain.issuer.der()),
            HOST,
        )
        .expect("the same tracker with the missing issuer supplied");
    });
}

#[test]
fn unknown_revocation_status_does_not_trigger_ocsp_or_crl_downloads() {
    // Exercise each source independently so one cannot mask a request to the other.
    for ocsp in [true, false] {
        without_retrieval(move |address| {
            let chain = Chain::new();
            let leaf = chain.leaf(SystemTime::now() + DAY, |params| {
                if ocsp {
                    params
                        .custom_extensions
                        .push(access(1, &format!("http://{address}/ocsp")));
                } else {
                    params.crl_distribution_points.push(CrlDistributionPoint {
                        uris: vec![format!("http://{address}/issuer.crl")],
                    });
                }
            });
            verify(
                &chain.verifier(),
                &leaf,
                std::slice::from_ref(chain.issuer.der()),
                HOST,
            )
            .expect("the trusted chain tolerates unknown revocation status");
        });
    }
}
