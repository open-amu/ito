//! A subnet check alone cannot distinguish matching prefixes on two links.

use super::*;

#[test]
fn local_discovery_accepts_only_memberships_of_its_own_receiver() {
    let local = Ipv4Addr::LOCALHOST;
    let sockets = Sockets::open(local).expect("loopback group");
    ito_lt_sys::verify_multicast_v4(&sockets.receiver).expect("no other interface");
    sockets.verify(local).expect("verified membership policy");
    sockets.leave(local).expect("release");
}

#[test]
fn readback_rejects_a_receiver_with_the_kernel_default() {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("receiver");
    assert_eq!(
        ito_lt_sys::verify_multicast_v4(&socket)
            .expect_err("all memberships")
            .kind(),
        io::ErrorKind::InvalidData
    );
    ito_lt_sys::restrict_multicast_v4(&socket).expect("restrict");
    ito_lt_sys::verify_multicast_v4(&socket).expect("readback");
}
