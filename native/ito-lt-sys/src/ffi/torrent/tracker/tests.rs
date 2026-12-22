//! A corrupt native receipt can never imply an installed source grant.

use super::*;

#[test]
fn only_connections_backed_by_a_protocol_and_bounded_roster_count() {
    for protocols in [0, 1, 2, 3, 4, 7, 8, 16, 31, 32, u32::MAX] {
        for candidates in [0, 1, 4, 128, 129, u32::MAX] {
            for (http, udp) in [(0, 0), (1, 0), (0, 1), (2, 2), (3, 2), (u32::MAX, 1)] {
                let mut route = Route {
                    protocols,
                    candidates,
                    http,
                    udp,
                    ..Route::default()
                };
                if protocols != 0 {
                    route.transport = Actual::open_for_test();
                }
                let valid = protocols <= 31
                    && candidates <= 128
                    && (protocols != 0 || candidates == 0)
                    && (http == 0 || protocols & 1 != 0)
                    && (udp == 0 || protocols & 2 != 0)
                    && u64::from(http) + u64::from(udp) <= u64::from(candidates.min(4));
                assert_eq!(route.decode().is_ok(), valid);
            }
        }
    }
    assert!(
        Route {
            protocols: 1,
            ..Route::default()
        }
        .decode()
        .is_err()
    );
}
