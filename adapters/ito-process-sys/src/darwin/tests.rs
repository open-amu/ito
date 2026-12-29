//! Only a complete BSD reply or an explicit no-such-process error
//! distinguishes exit from a denied observation.

use super::*;

#[test]
#[ignore = "proc_pidinfo denies observation of a PID reused by another user"]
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
}

fn stopped() -> libc::proc_bsdinfo {
    let mut info = buffer();
    info.pbi_pid = 42;
    info.pbi_status = libc::SSTOP;
    info.pbi_start_tvsec = 100;
    info.pbi_start_tvusec = 11;
    info
}

#[test]
fn a_stopped_process_keeps_its_precise_start_while_a_zombie_is_gone() {
    let mut info = stopped();
    for status in [libc::SIDL, libc::SSTOP, libc::SRUN, libc::SSLEEP] {
        info.pbi_status = status;
        assert_eq!(decode(42, SIZE, &info).expect("live"), Some(100_000_011));
    }
    info.pbi_status = libc::SZOMB;
    assert_eq!(decode(42, SIZE, &info).expect("exited"), None);
}

#[test]
fn a_permission_failure_is_distinct_from_a_missing_process() {
    assert_eq!(
        failed(io::Error::from_raw_os_error(libc::ESRCH)).expect("gone"),
        None
    );
    for error in [libc::EPERM, libc::EACCES, libc::EINTR] {
        assert!(failed(io::Error::from_raw_os_error(error)).is_err());
    }
}

#[test]
fn short_foreign_or_malformed_observations_do_not_prove_exit() {
    let mut info = stopped();
    info.pbi_status = libc::SZOMB;
    assert!(decode(42, SIZE - 1, &info).is_err());
    assert!(decode(41, SIZE, &info).is_err());
    info.pbi_status = 0;
    assert!(decode(42, SIZE, &info).is_err());
    info.pbi_status = libc::SRUN;
    info.pbi_start_tvsec = u64::MAX;
    assert!(decode(42, SIZE, &info).is_err());
    info.pbi_start_tvsec = 0;
    assert!(decode(42, SIZE, &info).is_err());
    info.pbi_start_tvsec = 1;
    info.pbi_start_tvusec = 1_000_000;
    assert!(decode(42, SIZE, &info).is_err());
}
