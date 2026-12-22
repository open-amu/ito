//! A loopback proxy terminates the entire exchange in memory. It has no
//! upstream socket and cannot resolve names or forward the sample request.

mod tls;

use super::*;
use crate::{
    Client, MAX_DNS_ANSWERS, Resolver,
    TrackerProtocol::{Http, Udp},
    tests::sample,
};
use std::{
    io::{BufRead, BufReader},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Cache(bool);

impl Resolver for Cache {
    fn lookup(&self, host: &str, answers: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize> {
        assert_eq!(host, "tracker.invalid");
        answers[0] = *destination().ip();
        if !self.0 {
            return Ok(1);
        }
        answers[1] = Ipv4Addr::LOCALHOST;
        Ok(2)
    }
}

fn local() -> (TcpListener, ProxyEndpoint) {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("private listener");
    socket.set_nonblocking(true).expect("no waiting");
    let endpoint =
        ProxyEndpoint::new(socket.local_addr().expect("listener").port()).expect("proxy");
    (socket, endpoint)
}

fn accept(listener: TcpListener) -> TcpStream {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Ok((socket, _)) = listener.accept() {
            socket.set_nonblocking(false).expect("blocking peer");
            let timeout = Some(Duration::from_secs(3));
            socket.set_read_timeout(timeout).expect("read timeout");
            socket.set_write_timeout(timeout).expect("write timeout");
            return socket;
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("proxy not reached");
}

fn greeting(socket: &mut TcpStream) {
    let mut hello = [0; 3];
    socket.read_exact(&mut hello).expect("greeting");
    assert_eq!(hello, GREETING);
}

#[test]
fn the_exact_profile_proxy_gets_one_ipv4_tunnel_and_preserves_the_original_http_host() {
    let (listener, endpoint) = local();
    let server = thread::spawn(move || {
        let mut socket = accept(listener);
        greeting(&mut socket);
        socket.write_all(&ACCEPT[..2]).expect("accept");
        let mut frame = [0; 10];
        socket.read_exact(&mut frame).expect("target");
        assert_eq!(frame, [5, 1, 0, 1, 8, 8, 8, 8, 0, 80]);
        socket.write_all(&ACCEPT[2..]).expect("tunnel");
        let mut stream = BufReader::new(socket);
        let mut text = String::new();
        while !text.ends_with("\r\n\r\n") {
            assert!(stream.read_line(&mut text).expect("header") > 0);
        }
        assert!(text.starts_with("GET /announce?"));
        assert!(text.contains("\r\nHost: tracker.invalid\r\n"));
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nd8:intervali1800e5:peers0:e")
            .expect("reply");
    });
    let client = Client::new(Duration::from_secs(5))
        .expect("client")
        .with_proxy(endpoint)
        .with_resolver(Arc::new(Cache(false)));
    let mut request = sample(Http);
    request.proxy = Some(endpoint);
    let reply = client
        .announce("http://tracker.invalid/announce", &request, &|| true)
        .expect("through the proxy");
    server.join().expect("server");
    assert_eq!(reply.interval, 1800);
    assert!(reply.peers.is_empty());
}

#[test]
fn a_policy_mismatch_udp_or_a_non_global_destination_never_reaches_the_proxy() {
    let (listener, endpoint) = local();
    let (_another, other) = local();
    let client = Client::new(Duration::from_secs(1))
        .expect("client")
        .with_proxy(endpoint)
        .with_resolver(Arc::new(Cache(true)));
    for (proxy, proto, origin) in [
        (None, Http, "http://no-resolution.invalid"),
        (Some(other), Http, "http://no-resolution.invalid"),
        (Some(endpoint), Udp, "udp://no-resolution.invalid:1080"),
        (Some(endpoint), Http, "http://tracker.invalid"),
        (Some(endpoint), Http, "http://127.0.0.1:1080"),
        (Some(endpoint), Http, "http://169.254.169.254/"),
        (Some(endpoint), Http, "http://tracker.invalid:22"),
    ] {
        let mut request = sample(proto);
        request.proxy = proxy;
        assert_eq!(
            client.announce(origin, &request, &|| true).err(),
            Some(TrackerError::Forbidden)
        );
    }
    assert_eq!(
        listener.accept().expect_err("untouched").kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_withdrawal_during_method_negotiation_blocks_the_connect_request() {
    let (listener, endpoint) = local();
    let current = Arc::new(AtomicBool::new(true));
    let revoke = current.clone();
    let server = thread::spawn(move || {
        let mut socket = accept(listener);
        greeting(&mut socket);
        revoke.store(false, Ordering::Release);
        let _ = socket.write_all(&ACCEPT[..2]);
        let mut bytes = Vec::new();
        let _ = socket.read_to_end(&mut bytes);
        assert!(bytes.is_empty());
    });
    let client = Client::new(Duration::from_secs(3))
        .expect("client")
        .with_proxy(endpoint);
    let mut request = sample(Http);
    request.proxy = Some(endpoint);
    assert_eq!(
        client
            .announce("http://8.8.8.8/", &request, &|| current
                .load(Ordering::Acquire))
            .err(),
        Some(TrackerError::Cancelled)
    );
    server.join().expect("server");
}

#[test]
fn stalling_the_proxy_greeting_exhausts_the_same_announce_deadline_without_a_retry() {
    let (listener, endpoint) = local();
    let server = thread::spawn(move || {
        let mut socket = accept(listener);
        greeting(&mut socket);
        let mut bytes = Vec::new();
        socket
            .read_to_end(&mut bytes)
            .expect("EOF when deadline elapses");
        assert!(bytes.is_empty());
    });
    let client = Client::new(Duration::from_millis(450))
        .expect("client")
        .with_proxy(endpoint);
    let mut request = sample(Http);
    request.proxy = Some(endpoint);
    let result = client.announce("http://8.8.8.8/", &request, &|| true);
    assert_eq!(result.err(), Some(TrackerError::Timeout));
    server.join().expect("server");
}
