//! Four loopback tunnels consume full HTTP requests and never answer.
//! The test proxy has no upstream socket, DNS lookup or forwarding path.

use super::*;
use crate::announce::pool::Announcers;
use ito_credentials::{KeySlot, KeyStore, KeyVersion, SecretKey, Vault};
use ito_ports::{
    network::ProxyEndpoint,
    sources::{SourceError, SourceList, SourceVault},
    store::StoreFailure,
};
use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

struct Keys;

impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        Ok(SecretKey::new(match slot {
            KeySlot::Replay => [1; 32],
            KeySlot::Encryption(_) => [2; 32],
        }))
    }
    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        panic!("discovery cannot create keys")
    }
}

const LIMIT: Duration = Duration::from_secs(5);

fn consume(listener: &TcpListener) -> TcpStream {
    let start = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == ErrorKind::WouldBlock && start.elapsed() < LIMIT => {
                thread::yield_now();
            }
            Err(error) => panic!("missing connection {error}"),
        }
    };
    stream.set_nonblocking(false).expect("bounded waits");
    stream.set_read_timeout(Some(LIMIT)).expect("read timeout");
    stream
        .set_write_timeout(Some(LIMIT))
        .expect("write timeout");
    let mut greeting = [0; 3];
    stream.read_exact(&mut greeting).expect("greeting");
    assert_eq!(greeting, [5, 1, 0]);
    stream.write_all(&[5, 0]).expect("no authentication");
    let mut connect = [0; 10];
    stream.read_exact(&mut connect).expect("destination");
    assert_eq!(connect, [5, 1, 0, 1, 8, 8, 8, 8, 0, 80]);
    stream
        .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
        .expect("accepted");
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        assert!(header.len() < 4096);
        let mut byte = [0];
        stream.read_exact(&mut byte).expect("http request");
        header.push(byte[0]);
    }
    assert!(header.starts_with(b"GET /announce?"));
    stream
}

#[test]
fn four_unanswered_announces_cancel_individually_and_close_before_the_wire_deadline() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("private proxy");
    listener.set_nonblocking(true).expect("bounded accept");
    let proxy = ProxyEndpoint::new(listener.local_addr().expect("address").port()).expect("port");
    let client = Arc::new(
        ito_tracker::Client::new(Duration::from_secs(45))
            .expect("client")
            .with_proxy(proxy),
    );
    let pool = Announcers::new().expect("start");
    let closing = Arc::new(AtomicBool::new(false));
    let (done, replies) = mpsc::channel();
    for number in 1..=4 {
        let task = TaskId::new(number).expect("task");
        let done = done.clone();
        let closing = closing.clone();
        let client = client.clone();
        pool.enqueue(task, move |cancelled, _| {
            let binding = SourceBinding {
                profile: ProfileId::new(1).expect("profile"),
                task,
                source: SourceId::new(number).expect("source"),
            };
            let vault = Vault::new(&Keys, binding.profile, KeyVersion::new(1).expect("slot"));
            let mut list = SourceList::new();
            list.push(SourceKind::Tracker, 0, "http://8.8.8.8/announce")
                .expect("tracker");
            let tag = vault.tag(binding, &list).expect("tag");
            let batch = vault.seal_sources(binding, &list, tag).expect("seal");
            let mut request = request();
            request.protocol = TrackerProtocol::Http;
            request.proxy = Some(proxy);
            let transport = vault.trackers(&client);
            let route = Current {
                transport: &transport,
                closing: &closing,
                cancelled,
                selected: None,
            };
            let reply = route.announce(TrackerSources::Initial(&batch), 1, &request, &|| true);
            assert_eq!(reply.err(), Some(TrackerError::Cancelled));
            done.send(task).expect("return");
            0
        })
        .expect("submit");
    }
    let mut sockets: Vec<_> = (0..4).map(|_| consume(&listener)).collect();
    let first = TaskId::new(1).expect("first");
    assert_eq!(pool.stop(first), Err(StoreFailure::Busy.into()));
    assert_eq!(replies.recv_timeout(LIMIT).expect("first cancelled"), first);
    assert!(replies.try_recv().is_err());
    closing.store(true, Ordering::Release);
    pool.close();
    for _ in 0..3 {
        replies.recv_timeout(LIMIT).expect("cancel bounded wait");
    }
    pool.join().expect("joined");
    for socket in &mut sockets {
        assert_eq!(socket.read(&mut [0; 1]).expect("closed"), 0);
    }
}
