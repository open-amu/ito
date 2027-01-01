//! A working family cannot mask a pending sibling. There is no route
//! selection or DNS work for an unsubscribed or unauthorized family.

use super::*;

#[test]
fn only_an_authorized_nonempty_family_needing_a_route_runs_a_probe() {
    use DhtStatus::{Active, Failed, Waiting};
    use ito_ports::network::PeerFamilies::{Dual, Ipv4, Ipv6};
    for state in [Waiting, Failed] {
        assert_eq!(pending(Ipv4, [Some(Active), Some(state)]), [false, false]);
        assert_eq!(pending(Ipv6, [Some(state), Some(Active)]), [false, false]);
        assert_eq!(pending(Dual, [Some(Active), Some(state)]), [false, true]);
        assert_eq!(pending(Dual, [Some(state), Some(Active)]), [true, false]);
        assert_eq!(pending(Dual, [None, Some(state)]), [false, true]);
        assert_eq!(pending(Ipv6, [Some(state), None]), [false, false]);
    }
    assert_eq!(pending(Dual, [None, None]), [false, false]);
}
