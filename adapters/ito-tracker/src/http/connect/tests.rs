//! A delayed or failed TCP handshake consumes one absolute budget. The
//! permission check must win even if readiness arrives during withdrawal.

use super::*;
use std::{
    cell::Cell,
    net::{Ipv4Addr, TcpListener},
};

#[test]
fn one_pinned_tcp_attempt_gets_up_to_eight_seconds_of_the_existing_deadline() {
    let grant = Deadline::new(Duration::from_secs(45), &|| true).expect("grant");
    for millis in [1, 199, 200, 201, 3000, 7999, 8000, 8001, 45000] {
        let elapsed = Cell::new(Duration::ZERO);
        let mut waits = 0;
        let result = wait(
            &grant,
            Duration::from_millis(millis),
            || elapsed.get(),
            |slice| {
                assert!(!slice.is_zero() && slice <= Duration::from_millis(200));
                elapsed.set(elapsed.get() + slice);
                waits += 1;
                Ok(false)
            },
        );
        assert_eq!(result, Err(TrackerError::ConnectTimeout));
        assert_eq!(elapsed.get(), Duration::from_millis(millis.min(8000)));
        assert_eq!(waits, millis.min(8000).div_ceil(200));
    }
}

#[test]
fn withdrawal_ends_a_pending_ready_or_interrupted_wait_after_one_slice() {
    for ready in [
        Ok(false),
        Ok(true),
        Err(io::ErrorKind::Interrupted),
        Err(io::ErrorKind::ConnectionRefused),
    ] {
        let allowed = Cell::new(true);
        let current = || allowed.get();
        let deadline = Deadline::new(Duration::from_secs(10), &current).expect("deadline");
        let mut waits = 0;
        let outcome = wait(
            &deadline,
            LIMIT,
            || Duration::ZERO,
            |slice| {
                assert_eq!(slice, Duration::from_millis(200));
                waits += 1;
                assert_eq!(waits, 1);
                allowed.set(false);
                ready.map_err(Into::into)
            },
        );
        assert_eq!(outcome, Err(TrackerError::Cancelled));
        allowed.set(true);
        assert_eq!(deadline.remaining(), Err(TrackerError::Cancelled));
    }
}

#[test]
fn an_interruption_does_not_reset_the_budget_and_readiness_must_precede_expiry() {
    for (end, expected) in [(249, Ok(())), (250, Err(TrackerError::ConnectTimeout))] {
        let deadline = Deadline::new(Duration::from_secs(10), &|| true).expect("deadline");
        let elapsed = Cell::new(0);
        let mut slices = Vec::new();
        let result = wait(
            &deadline,
            Duration::from_millis(250),
            || Duration::from_millis(elapsed.get()),
            |slice| {
                slices.push(slice.as_millis());
                match slices.len() {
                    1 => {
                        elapsed.set(80);
                        Err(io::ErrorKind::Interrupted.into())
                    }
                    2 => {
                        elapsed.set(end);
                        Ok(true)
                    }
                    _ => panic!("wait after completion"),
                }
            },
        );
        assert_eq!(slices, [200, 170]);
        assert_eq!(result, expected);
    }
}

#[test]
fn tcp_timeouts_remain_distinct_from_response_timeouts_even_at_the_deadline() {
    let expired = Deadline::new(Duration::ZERO, &|| true).expect("expired");
    let revoked = Deadline::new(Duration::ZERO, &|| false).expect("revoked");
    for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock] {
        assert_eq!(tcp_error(kind.into()), TrackerError::ConnectTimeout);
        assert_eq!(failure(kind.into()), TrackerError::Timeout);
    }
    assert_eq!(
        tcp_error(io::ErrorKind::ConnectionRefused.into()),
        TrackerError::Unavailable
    );
    let failed = Err::<(), _>(TrackerError::ConnectTimeout);
    let unavailable = Err::<(), _>(TrackerError::RouteUnavailable);
    assert_eq!(expired.finish(unavailable), unavailable);
    assert_eq!(revoked.finish(unavailable), Err(TrackerError::Cancelled));
    assert_eq!(expired.finish(failed), failed);
    assert_eq!(expired.finish(Ok(())), Err(TrackerError::Timeout));
    assert_eq!(revoked.finish(failed), Err(TrackerError::Cancelled));
}

#[test]
fn a_cancelled_grant_does_not_connect_and_an_authorized_socket_is_returned_in_blocking_mode() {
    #[cfg(windows)]
    let _winsock = Winsock::start().expect("startup");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("local");
    let hop = SocketAddrV4::new(Ipv4Addr::LOCALHOST, addr.port());
    let cancelled = Deadline::new(LIMIT, &|| false).expect("revoked");
    assert_eq!(open(hop, &cancelled).err(), Some(TrackerError::Cancelled));
    assert_eq!(
        listener.accept().expect_err("no connection").kind(),
        io::ErrorKind::WouldBlock
    );
    let deadline = Deadline::new(LIMIT, &|| true).expect("deadline");
    let stream = open(hop, &deadline).expect("connect");
    assert_eq!(stream.peer_addr().expect("peer"), addr);
    #[cfg(unix)]
    {
        use rustix::{fs, io};
        assert!(
            !fs::fcntl_getfl(&stream)
                .expect("blocking")
                .contains(fs::OFlags::NONBLOCK)
        );
        assert!(
            io::fcntl_getfd(&stream)
                .expect("exec flag")
                .contains(io::FdFlags::CLOEXEC)
        );
    }
    #[cfg(target_vendor = "apple")]
    assert!(rustix::net::sockopt::socket_nosigpipe(&stream).expect("no sigpipe"));
}

#[test]
fn local_socket_creation_or_poll_failure_cannot_implicate_a_private_site() {
    let current = Deadline::new(LIMIT, &|| true).expect("current");
    let hop = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1234);
    let unavailable = io::Error::other("no local descriptors");
    assert_eq!(
        dial(Err(unavailable), hop, &current).err(),
        Some(TrackerError::RouteUnavailable)
    );
    assert_eq!(
        wait(
            &current,
            LIMIT,
            || Duration::ZERO,
            |_| Err(io::ErrorKind::OutOfMemory.into())
        ),
        Err(TrackerError::RouteUnavailable)
    );
}

#[test]
fn a_late_trust_setup_failure_survives_the_deadline_but_not_withdrawal() {
    let expired = Deadline::new(Duration::ZERO, &|| true).expect("expired");
    let revoked = Deadline::new(Duration::ZERO, &|| false).expect("revoked");
    let local = Err::<(), _>(TrackerError::TrustUnavailable);
    assert_eq!(expired.finish(local), local);
    assert_eq!(revoked.finish(local), Err(TrackerError::Cancelled));
}
