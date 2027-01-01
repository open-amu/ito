//! Only a positively identified gap counts. An inconclusive scan must
//! never let the caller act on a partial total.

use super::scan;
use std::io;

#[test]
fn no_demand_or_no_slots_avoids_all_descriptor_probes() {
    for (soft, needed) in [(0, u32::MAX), (libc::RLIM_INFINITY, 0)] {
        assert_eq!(
            scan(soft, needed, |_| panic!("unexpected probe")).expect("empty"),
            0
        );
    }
}

#[test]
fn the_soft_limit_and_the_probe_bound_both_exclude_the_next_slot() {
    for (soft, expected) in [
        (3, 3),
        (8192, 8192),
        (8193, 8192),
        (libc::RLIM_INFINITY, 8192),
    ] {
        let mut seen = 0;
        let count = scan(soft, u32::MAX, |fd| {
            assert_eq!(fd, seen);
            seen += 1;
            Err(io::Error::from_raw_os_error(libc::EBADF))
        });
        assert_eq!(seen, expected);
        assert_eq!(count.expect("bounded"), expected as u32);
    }
}

#[test]
fn only_bad_descriptors_count_and_the_last_requested_gap_ends_the_scan() {
    let result = scan(200, 2, |fd| match fd {
        0 => Ok(0),
        1 | 3 => Err(io::Error::from_raw_os_error(libc::EBADF)),
        2 => Ok(libc::FD_CLOEXEC),
        _ => panic!("probed past demand"),
    });
    assert_eq!(result.expect("two gaps"), 2);
}

#[test]
fn an_unexpected_failure_discards_the_partial_sample() {
    for code in [libc::EINTR, libc::EPERM] {
        let error = scan(200, 2, |fd| match fd {
            0 => Err(io::Error::from_raw_os_error(libc::EBADF)),
            1 => Err(io::Error::from_raw_os_error(code)),
            _ => panic!("continued after error"),
        })
        .expect_err("incomplete sample");
        assert_eq!(error.raw_os_error(), Some(code));
    }
}
