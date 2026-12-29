//! An empty successful reply means no process. A denied query or a
//! partial kinfo_proc cannot distinguish a live process from a dead one.

use super::*;

#[test]
fn a_pid_now_owned_by_launchd_with_a_different_start_is_gone_for_an_ordinary_user() {
    // SAFETY: geteuid takes no arguments and borrows no memory.
    #[expect(
        unsafe_code,
        reason = "root can already inspect other users' processes"
    )]
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let current = ProcessIdentity::current().expect("the caller's boot and start");
    let reused = ProcessIdentity { pid: 1, ..current };
    assert_eq!(reused.observe(), crate::OwnerState::Gone);
    let launchd = lookup(1).expect("query PID 1").expect("launchd is running");
    assert_ne!(current.start, launchd);
}

#[test]
fn an_error_observing_a_different_pid_never_establishes_exit() {
    let caller = ProcessIdentity::current().expect("caller");
    let other = ProcessIdentity { pid: 1, ..caller };
    for error in [libc::EPERM, libc::EACCES, libc::EINTR, libc::ESRCH] {
        assert_eq!(
            other.classify(Some(caller), |_| Err(io::Error::from_raw_os_error(error))),
            crate::OwnerState::Unknown
        );
    }
}

fn stopped() -> KinfoProc {
    let mut info = buffer();
    info.pid = 42;
    info.status = libc::SSTOP as u8;
    info.start.tv_sec = 100;
    info.start.tv_usec = 11;
    info
}

#[test]
fn a_stopped_process_keeps_its_precise_start_while_a_zombie_is_gone() {
    let mut info = stopped();
    for status in [libc::SIDL, libc::SSTOP, libc::SRUN, libc::SSLEEP] {
        info.status = status as u8;
        assert_eq!(decode(42, SIZE, &info).expect("live"), Some(100_000_011));
    }
    info.status = libc::SZOMB as u8;
    assert_eq!(decode(42, SIZE, &info).expect("exited"), None);
}

#[test]
fn a_successful_empty_reply_means_the_pid_is_unassigned() {
    assert_eq!(decode(42, 0, &buffer()).expect("absent"), None);
}

#[test]
fn short_foreign_or_malformed_observations_do_not_prove_exit() {
    let mut info = stopped();
    info.status = libc::SZOMB as u8;
    assert!(decode(42, SIZE - 1, &info).is_err());
    assert!(decode(42, SIZE + 1, &info).is_err());
    assert!(decode(41, SIZE, &info).is_err());
    info.status = 0;
    assert!(decode(42, SIZE, &info).is_err());
    info.status = libc::SRUN as u8;
    info.start.tv_sec = i64::MAX;
    assert!(decode(42, SIZE, &info).is_err());
    info.start.tv_sec = 0;
    assert!(decode(42, SIZE, &info).is_err());
    info.start.tv_sec = 1;
    info.start.tv_usec = -1;
    assert!(decode(42, SIZE, &info).is_err());
    info.start.tv_usec = 1_000_000;
    assert!(decode(42, SIZE, &info).is_err());
}
