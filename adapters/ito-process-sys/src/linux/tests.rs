//! Linux can hide live tasks and display a zombie leader while its
//! thread group still runs. Neither observation establishes exit.

use super::*;
use crate::OwnerState::{Alive, Gone, Unknown};

#[test]
fn the_record_uses_the_offset_reported_by_this_kernel() {
    let caller = current().expect("local process");
    if no_time_namespaces().expect("kernel namespace listing") {
        assert_eq!(caller.boottime_offset_ns, 0);
    } else {
        let data = read_proc("/proc/self/timens_offsets").expect("clock offsets");
        assert_eq!(Some(caller.boottime_offset_ns), parse_offsets(&data));
    }
}

fn offset_owner(namespace: u64, boottime: &str) -> ProcessIdentity {
    let data = format!("monotonic  10  99\nboottime   {boottime}\n");
    ProcessIdentity {
        boot: [1; 16],
        pid: 42,
        start: 100,
        pid_namespace: 7,
        boottime_offset_ns: observed_offset(
            Ok(namespace),
            Ok(namespace),
            Ok(data.into_bytes()),
            || Ok(false),
        )
        .expect("comparable clock"),
    }
}

#[test]
fn equal_boottime_offsets_keep_a_live_pid_comparable_across_time_namespaces() {
    let old = offset_owner(11, "0 0");
    let caller = ProcessIdentity {
        pid: 43,
        ..offset_owner(12, "0 0")
    };
    assert_eq!(old.classify(Some(caller), |_| Ok(Some(old.start))), Alive);
}

#[test]
fn equal_boottime_offsets_preserve_exit_after_a_time_namespace_change() {
    let old = offset_owner(11, "-1 999999999");
    let caller = ProcessIdentity {
        pid: 43,
        ..offset_owner(12, "-1 999999999")
    };
    assert_eq!(old.classify(Some(caller), |_| Ok(None)), Gone);
    assert_eq!(
        old.classify(Some(caller), |_| Ok(Some(old.start + 1))),
        Gone
    );
}

#[test]
fn a_different_pid_namespace_or_one_nanosecond_difference_still_blocks_exit() {
    let old = offset_owner(11, "-1 999999999");
    let foreign = ProcessIdentity {
        pid_namespace: 8,
        ..old
    };
    for caller in [foreign, offset_owner(12, "0 0")] {
        assert_eq!(old.classify(Some(caller), |_| Ok(None)), Unknown);
    }
}

#[test]
fn the_offset_for_children_must_also_describe_the_reading_process() {
    let offsets = || Ok(b"monotonic 0 0\nboottime 0 0\n".to_vec());
    assert_eq!(
        observed_offset(Ok(11), Ok(12), offsets(), || Ok(false)),
        None
    );
    assert_eq!(
        observed_offset(Ok(11), Ok(11), Err(NotFound.into()), || Ok(true)),
        None
    );
    assert_eq!(
        observed_offset(Ok(11), Err(NotFound.into()), offsets(), || Ok(true)),
        None
    );
    assert_eq!(
        observed_offset(Err(NotFound.into()), Ok(11), offsets(), || Ok(true)),
        None
    );
}

#[test]
fn only_confirmed_absence_of_time_namespaces_permits_defaulting_to_zero() {
    let missing = || Err(NotFound.into());
    let absent = || Err(NotFound.into());
    let denied = io::ErrorKind::PermissionDenied;
    for (listing, expected) in [
        (Ok(true), Some(0)),
        (Ok(false), None),
        (Err(denied.into()), None),
    ] {
        assert_eq!(
            observed_offset(missing(), missing(), absent(), || listing),
            expected
        );
    }
    assert_eq!(
        observed_offset(Err(denied.into()), missing(), absent(), || Ok(true)),
        None
    );
    assert_eq!(
        observed_offset(missing(), Err(denied.into()), absent(), || Ok(true)),
        None
    );
    assert_eq!(
        observed_offset(missing(), missing(), Err(denied.into()), || Ok(true)),
        None
    );
}

#[test]
fn signed_offsets_preserve_every_nanosecond_in_range() {
    for (fields, expected) in [
        ("0 12", 12),
        ("-1 999999999", -1),
        ("-2 1", -1_999_999_999),
        ("-9223372037 145224192", i64::MIN),
        ("9223372036 854775807", i64::MAX),
    ] {
        assert_eq!(offset_owner(11, fields).boottime_offset_ns, expected);
    }
}

#[test]
fn incomplete_ambiguous_or_unrepresentable_offsets_are_unknown() {
    for data in [
        "monotonic 0 0\n",
        "boottime 0 0\n",
        "monotonic 0 0\nboottime 0 0",
        "monotonic 0 0\nboottime 0 0\nboottime 0 0\n",
        "monotonic 0 0\nmonotonic 0 0\nboottime 0 0\n",
        "monotonic 0 0\nboottime 0\n",
        "monotonic 0 0\nboottime 0 0 0\n",
        "monotonic 0 0\nboottime 0 -1\n",
        "monotonic 0 0\nboottime 0 1000000000\n",
        "monotonic 0 0\nboottime 9223372036 854775808\n",
        "monotonic 0 0\nboottime -9223372037 145224191\n",
        "monotonic 0 0\nboottime not-a-number 0\n",
    ] {
        assert_eq!(parse_offsets(data.as_bytes()), None, "{data:?}");
    }
}

#[test]
fn a_file_outside_procfs_cannot_supply_the_boot_identity() {
    assert_eq!(
        read_proc("/dev/null").expect_err("not procfs").kind(),
        InvalidData
    );
}

#[test]
fn parent_proc_mount_or_missing_namespace_does_not_supply_local_pids() {
    assert!(local_pids(b"Pid:\t42\nNStgid:\t42\nNSpid:\t42\n", 42));
    assert!(!local_pids(b"NStgid:\t42\t42\n", 42));
    assert!(!local_pids(b"NStgid:\t11\n", 42));
    assert!(!local_pids(b"Pid:\t42\n", 42));
}

#[test]
fn a_process_name_cannot_shift_the_start_field() {
    let data =
        b"42 (x) \xff\n(a)b)) T 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 9876543210 23\n";
    assert_eq!(parse_stat(data, 42), Some(9876543210));
    assert_eq!(parse_stat(data, 4), None);
    assert_eq!(parse_stat(&data[..data.len() - 3], 42), None);
    assert_eq!(parse_stat(b"42 (a) R 2\n", 42), None);
}

#[test]
fn hidden_processes_and_invalid_descriptors_do_not_prove_exit() {
    let hidden = || Err(io::ErrorKind::NotFound.into());
    assert!(observed_start(PollFlags::empty(), hidden()).is_err());
    for flag in [PollFlags::ERR, PollFlags::NVAL] {
        assert!(observed_start(flag | PollFlags::IN, Ok(1)).is_err());
    }
    for flag in [PollFlags::IN, PollFlags::HUP] {
        assert_eq!(observed_start(flag, hidden()).expect("exited"), None);
    }
}

#[test]
fn a_zombie_leader_with_running_threads_keeps_the_start_time() {
    let data = b"42 (a) Z 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 2 0 321 23\n";
    let start = parse_stat(data, 42).ok_or_else(|| io::Error::from(InvalidData));
    assert_eq!(
        observed_start(PollFlags::empty(), start).expect("running"),
        Some(321)
    );
}
