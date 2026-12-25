//! Losing the original unicast assignment invalidates the local membership.

use super::*;
use windows_sys::Win32::Networking::WinSock::{IpDadStateTentative, SOCKADDR_IN};

#[test]
fn migration_disappearance_and_ambiguous_ownership_lose_the_original_index() {
    let local = Ipv4Addr::new(192, 168, 2, 3);
    let mut address = SOCKADDR_IN {
        sin_family: AF_INET,
        ..Default::default()
    };
    address.sin_addr.S_un.S_addr = u32::from_ne_bytes(local.octets());
    let mut row = MIB_UNICASTIPADDRESS_ROW {
        InterfaceIndex: 4,
        DadState: IpDadStatePreferred,
        ..Default::default()
    };
    row.Address.Ipv4 = address;
    assert_eq!(resolve(&[row], local), NonZeroU32::new(4));
    assert_eq!(resolve(&[], local), None);
    assert_eq!(resolve(&[row], Ipv4Addr::LOCALHOST), None);
    let mut moved = row;
    moved.InterfaceIndex = 5;
    assert_eq!(resolve(&[moved], local), NonZeroU32::new(5));
    assert_eq!(resolve(&[row, moved], local), None);
    row.DadState = IpDadStateTentative;
    assert_eq!(resolve(&[row], local), None);
    moved.InterfaceIndex = 0;
    assert_eq!(resolve(&[moved], local), None);
}
