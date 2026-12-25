//! A valid-looking peer message from another interface must still be dropped.

use super::*;
use std::net::Ipv4Addr;
use windows_sys::Win32::Networking::WinSock::{IN_ADDR, IN_ADDR_0};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 192, 152, 143);

fn packet() -> (Control, WSAMSG) {
    let control = Control {
        header: CMSGHDR {
            cmsg_len: size_of::<Control>(),
            cmsg_level: IPPROTO_IP,
            cmsg_type: IP_PKTINFO,
        },
        info: IN_PKTINFO {
            ipi_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(GROUP.octets()),
                },
            },
            ipi_ifindex: 7,
        },
    };
    let mut message = WSAMSG::default();
    message.Control.len = size_of::<Control>() as u32;
    (control, message)
}

#[test]
fn only_the_exact_interface_and_multicast_destination_can_supply_a_peer() {
    let (mut control, message) = packet();
    assert!(control.matches(&message, 7, GROUP));
    assert!(!control.matches(&message, 8, GROUP));
    assert!(!control.matches(&message, 7, Ipv4Addr::LOCALHOST));
    control.info.ipi_ifindex = 0;
    assert!(!control.matches(&message, 7, GROUP));
}

#[test]
fn a_missing_short_duplicate_or_truncated_record_never_authorizes_a_prefix() {
    let (control, mut message) = packet();
    for flags in [MSG_TRUNC, MSG_CTRUNC, MSG_TRUNC | MSG_CTRUNC] {
        message.dwFlags = flags;
        assert!(!control.matches(&message, 7, GROUP));
    }
    message.dwFlags = 0;
    for len in [0, 15, 16, 23, 25, 48, u32::MAX] {
        message.Control.len = len;
        assert!(!control.matches(&message, 7, GROUP));
    }
    let (mut control, message) = packet();
    for len in [0, 16, 23, 25, usize::MAX] {
        control.header.cmsg_len = len;
        assert!(!control.matches(&message, 7, GROUP));
    }
    let (mut control, message) = packet();
    control.header.cmsg_level += 1;
    assert!(!control.matches(&message, 7, GROUP));
    control.header.cmsg_level = IPPROTO_IP;
    control.header.cmsg_type += 1;
    assert!(!control.matches(&message, 7, GROUP));
}
