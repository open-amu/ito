//! Live Winsock readback must catch a changed assignment or a disabled option.

use super::*;

#[test]
fn loss_of_the_original_interface_or_packet_info_revokes_the_receiver() {
    let local = Ipv4Addr::LOCALHOST;
    let source = UdpSocket::bind((local, 0)).expect("Winsock");
    let group = SocketAddrV4::new(Ipv4Addr::new(239, 192, 152, 143), 6771);
    let index = MulticastV4::resolve(local).expect("assigned link");
    let other = NonZeroU32::new(if index.get() == 1 { 2 } else { 1 }).expect("wrong grant");
    assert!(matches!(MulticastV4::open(local, group, other),
        Err(error) if error.kind() == io::ErrorKind::AddrNotAvailable));
    assert!(matches!(MulticastV4::open(local, group, NonZeroU32::MAX),
        Err(error) if error.kind() == io::ErrorKind::InvalidInput));
    let mut owner = MulticastV4::open(local, group, index).expect("loopback receiver");
    owner.verify().expect("fresh assignment");
    let original = owner.interface;
    owner.interface = other;
    assert_eq!(
        owner.verify().expect_err("moved").kind(),
        io::ErrorKind::AddrNotAvailable
    );
    owner.interface = original;
    let disabled = 0i32;
    // SAFETY: This test owns a live receiver. The option copies exactly one integer.
    let result = unsafe {
        setsockopt(
            owner.raw(),
            IPPROTO_IP,
            IP_PKTINFO,
            ptr::from_ref(&disabled).cast(),
            size_of_val(&disabled) as i32,
        )
    };
    assert_eq!(result, 0);
    assert_eq!(
        owner.verify().expect_err("unverified").kind(),
        io::ErrorKind::InvalidData
    );
    owner.leave().expect("release membership");
    drop(source);
}
