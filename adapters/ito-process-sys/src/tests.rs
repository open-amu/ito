//! Only complete observations in a comparable boot and namespace can
//! distinguish the previous owner from a reused process number.

use super::{OwnerState::*, ProcessIdentity, boot_uuid};

#[test]
fn this_owner_stays_alive_with_a_matching_start_time() {
    let owner = ProcessIdentity::current().expect("caller");
    assert_eq!(owner.pid, std::process::id());
    assert_eq!(owner.observe(), Alive);
    assert_eq!(ProcessIdentity::current(), Some(owner));
}

const PRIOR: ProcessIdentity = ProcessIdentity {
    boot: [1; 16],
    pid: 42,
    start: 9000,
    pid_namespace: 10,
    boottime_offset_ns: 11,
};

const CALLER: ProcessIdentity = ProcessIdentity { pid: 43, ..PRIOR };

#[test]
fn a_caller_cannot_lose_its_own_observation_to_a_second_lookup() {
    assert_eq!(
        PRIOR.classify(Some(PRIOR), |_| Err(
            std::io::ErrorKind::PermissionDenied.into()
        )),
        Alive
    );
}

#[test]
fn only_a_new_boot_or_a_new_start_distinguishes_reused_numbers() {
    let another_boot = ProcessIdentity {
        boot: [2; 16],
        ..CALLER
    };
    assert_eq!(
        PRIOR.classify(Some(another_boot), |_| Ok(Some(PRIOR.start))),
        Gone
    );
    assert_eq!(
        PRIOR.classify(Some(CALLER), |_| Ok(Some(PRIOR.start + 1))),
        Gone
    );
    assert_eq!(
        PRIOR.classify(Some(CALLER), |_| Ok(Some(PRIOR.start))),
        Alive
    );
}

#[test]
fn unknown_or_incomparable_owners_cannot_be_declared_gone() {
    let pid_ns = ProcessIdentity {
        pid_namespace: 8,
        ..CALLER
    };
    let different_offset = ProcessIdentity {
        boottime_offset_ns: -9,
        ..CALLER
    };
    for current in [None, Some(pid_ns), Some(different_offset)] {
        assert_eq!(PRIOR.classify(current, |_| Ok(None)), Unknown);
    }
    assert_eq!(
        PRIOR.classify(Some(CALLER), |_| Err(
            std::io::ErrorKind::PermissionDenied.into()
        )),
        Unknown
    );
}

#[test]
fn malformed_recorded_fields_cannot_be_treated_as_a_new_boot_or_process() {
    for malformed in [
        ProcessIdentity { pid: 0, ..PRIOR },
        ProcessIdentity {
            pid: u32::MAX,
            ..PRIOR
        },
        ProcessIdentity { start: 0, ..PRIOR },
        ProcessIdentity {
            boot: [0; 16],
            ..PRIOR
        },
    ] {
        assert_eq!(malformed.classify(Some(PRIOR), |_| Ok(None)), Unknown);
    }
}

#[test]
fn boot_identity_requires_a_complete_nonzero_uuid() {
    let uuid = b"ABCDef01-2345-6789-abcd-ef0123456789";
    assert_eq!(
        boot_uuid(uuid),
        Some([
            0xab, 0xcd, 0xef, 1, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 1, 0x23, 0x45, 0x67,
            0x89
        ])
    );
    for invalid in [
        &uuid[..35],
        b"00000000-0000-0000-0000-000000000000",
        b"ABCDef01_2345-6789-abcd-ef0123456789",
        b"ABCDef01-2345-6789-abcd-ef01234567Z9",
    ] {
        assert_eq!(boot_uuid(invalid), None);
    }
}

#[test]
fn the_same_child_is_alive_until_its_last_thread_exits_and_stays_gone_after_reaping() {
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let mut child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("child");
    child
        .stdin
        .as_mut()
        .expect("input")
        .write_all(b"x")
        .expect("signal");
    let mut ready = [0];
    child
        .stdout
        .as_mut()
        .expect("output")
        .read_exact(&mut ready)
        .expect("ready");
    assert_eq!(ready, [b'x']);
    let owner = ProcessIdentity {
        pid: child.id(),
        start: super::platform::lookup(child.id())
            .expect("lookup")
            .expect("running"),
        ..ProcessIdentity::current().expect("caller")
    };
    assert_eq!(owner.observe(), Alive);
    child.kill().expect("kill child");
    let deadline = Instant::now() + Duration::from_secs(5);
    while owner.observe() != Gone {
        assert!(
            Instant::now() < deadline,
            "unreaped zombie still counted as live"
        );
        std::thread::yield_now();
    }
    assert!(!child.wait().expect("reap").success());
    assert_eq!(owner.observe(), Gone);
}
