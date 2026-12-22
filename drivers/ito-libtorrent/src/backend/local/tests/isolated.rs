//! Run only on two assigned /32 addresses inside a sealed namespace.
//! Merely enabling a feature or having an RFC 1918 address never opts in.

use super::*;
use std::{fs, net::UdpSocket, thread};

fn receive(owner: &mut LocalDiscovery, wanted: SocketAddrV4) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let peers = owner.poll().expect("receive");
        if !peers.is_empty() {
            assert_eq!(peers, [wanted]);
            return;
        }
        assert!(Instant::now() < deadline, "missing multicast");
        thread::yield_now();
    }
}

#[test]
fn isolated_lan_discovers_only_its_topic_and_releases_membership_synchronously() {
    if std::env::var("ITO_ISOLATED_LAN").as_deref() != Ok("1") {
        return;
    }
    let interfaces = fs::read_to_string("/proc/net/dev").expect("interfaces");
    let names = interfaces
        .lines()
        .skip(2)
        .map(|line| line.split_once(':').expect("device").0.trim())
        .collect::<Vec<_>>();
    assert_eq!(names, ["lo"]);
    let routes = fs::read_to_string("/proc/net/route").expect("routes");
    assert_eq!(routes.lines().count(), 1);
    assert!(UdpSocket::bind((LOCAL, 0)).is_ok() && UdpSocket::bind((NEAR, 0)).is_ok());

    let mut alice = LocalDiscovery::open(LOCAL, 24, TOPIC, 1024).expect("first");
    let mut bob = LocalDiscovery::open(NEAR, 24, TOPIC, 65535).expect("second");
    let mut other = LocalDiscovery::open(NEAR, 24, [42; 20], 65534).expect("unrelated");
    let start = Instant::now();
    assert_eq!(alice.announce_at(start), Ok(PERIOD));
    receive(&mut bob, SocketAddrV4::new(LOCAL, 1024));
    assert!(other.poll().expect("other topic").is_empty());
    assert!(alice.poll().expect("self").is_empty());
    assert_eq!(
        alice.announce_at(start + PERIOD - Duration::from_millis(1)),
        Ok(Duration::from_millis(1))
    );
    assert_eq!(alice.announce_at(start), Ok(PERIOD));
    assert!(bob.poll().expect("suppressed").is_empty());
    assert_eq!(alice.announce_at(start + PERIOD), Ok(PERIOD));
    receive(&mut bob, SocketAddrV4::new(LOCAL, 1024));
    assert_eq!(bob.announce(), Ok(PERIOD));
    receive(&mut alice, SocketAddrV4::new(NEAR, 65535));

    // No worker is needed for receive. Even a backlog of complete
    // datagrams is divided into bounded rounds by the owner.
    for index in 0..=POLL_LIMIT {
        let port = 2000 + u16::try_from(index).expect("small page");
        bob.sockets
            .send(announcement(&TOPIC, port).as_bytes())
            .expect("queue");
    }
    let page = alice.poll().expect("bounded round");
    assert_eq!(page.len(), POLL_LIMIT);
    assert_eq!(page[0], SocketAddrV4::new(NEAR, 2000));
    receive(&mut alice, SocketAddrV4::new(NEAR, 2032));

    let packet = announcement(&TOPIC, 4321);
    bob.sockets
        .send(&vec![b'A'; MAX_BYTES + 120])
        .expect("oversize");
    for _ in 0..2 {
        bob.sockets.send(packet.as_bytes()).expect("duplicate");
    }
    receive(&mut alice, SocketAddrV4::new(NEAR, 4321));
    assert!(alice.poll().expect("empty").is_empty());

    alice.close().expect("leave");
    bob.close().expect("leave");
    drop(other);
    let _vacant = UdpSocket::bind(("239.192.152.143", 6771)).expect("all receivers released");
    println!("ITO_LAN membership=passed");
}
