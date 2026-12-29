//! Linux can hide live tasks and display a zombie leader while its
//! thread group still runs. Neither observation establishes exit.

use super::*;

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
