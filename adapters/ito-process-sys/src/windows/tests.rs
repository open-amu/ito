//! A successful reopen can still refer to an exited process. Only the
//! object's wait state distinguishes exit code 259 from a live owner.

use super::{OBSERVE, ProcessIdentity, creation, open};
use crate::OwnerState::{Alive, Gone, Unknown};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::io::AsHandle,
    process::{self, Command, Stdio},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND,
    },
    System::Threading::{PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE},
};

#[test]
fn the_current_process_has_a_stable_creation_time_and_is_alive() {
    let owner = ProcessIdentity::current().expect("current process");
    assert_eq!(owner.pid, process::id());
    assert_ne!(owner.start, 0);
    assert_eq!(owner.observe(), Alive);
    assert_eq!(ProcessIdentity::current(), Some(owner));
}

#[test]
fn a_reused_number_with_a_different_creation_time_means_the_old_owner_is_gone() {
    let owner = ProcessIdentity::current().expect("current process");
    for difference in [1, 1 << 32] {
        let previous = ProcessIdentity {
            start: owner.start ^ difference,
            ..owner
        };
        assert_eq!(previous.observe(), Gone);
    }
    assert_eq!(owner.observe(), Alive);
}

#[test]
fn zero_fields_cannot_establish_exit() {
    let owner = ProcessIdentity::current().expect("current process");
    assert_eq!(ProcessIdentity { pid: 0, ..owner }.observe(), Unknown);
    assert_eq!(ProcessIdentity { start: 0, ..owner }.observe(), Unknown);
}

#[test]
fn only_an_unassigned_number_can_prove_exit_when_open_fails() {
    let owner = ProcessIdentity {
        pid: 42,
        start: 500,
    };
    for (error, expected) in [
        (ERROR_INVALID_PARAMETER, Gone),
        (ERROR_ACCESS_DENIED, Unknown),
        (ERROR_INVALID_HANDLE, Unknown),
        (ERROR_NOT_FOUND, Unknown),
    ] {
        let denied = Err(io::Error::from_raw_os_error(error as i32));
        assert_eq!(owner.classify(denied), expected);
    }
}

#[test]
fn a_denied_creation_time_or_wait_cannot_prove_exit() {
    let owner = ProcessIdentity::current().expect("current process");
    for rights in [PROCESS_SYNCHRONIZE, PROCESS_QUERY_LIMITED_INFORMATION] {
        let limited = open(owner.pid, rights).expect("one right missing");
        assert_eq!(owner.classify(Ok(limited)), Unknown);
    }
}

#[test]
fn a_retained_process_with_exit_code_259_is_gone() {
    const CHILD: &str = "ITO_PROCESS_SYS_EXIT_259";
    if std::env::var_os(CHILD).is_some() {
        let owner = ProcessIdentity::current().expect("child identity");
        println!("creation={}", owner.start);
        io::stdout().flush().expect("send creation time");
        let mut byte = [0];
        io::stdin().read_exact(&mut byte).expect("exit request");
        assert_eq!(byte, [1]);
        process::exit(259);
    }
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "windows::tests::a_retained_process_with_exit_code_259_is_gone",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("child");
    let output = BufReader::new(child.stdout.take().expect("output"));
    let start = output
        .lines()
        .find_map(|line| {
            let line = line.expect("child response");
            let (_, value) = line.split_once("creation=")?;
            Some(value.parse().expect("creation time"))
        })
        .expect("child ready");
    let owner = ProcessIdentity {
        pid: child.id(),
        start,
    };
    assert_eq!(owner.observe(), Alive);
    child
        .stdin
        .take()
        .expect("input")
        .write_all(&[1])
        .expect("exit");
    assert_eq!(child.wait().expect("reap").code(), Some(259));
    assert_eq!(owner.observe(), Gone);
    let retained = open(owner.pid, OBSERVE).expect("reopen retained process");
    assert_eq!(creation(retained.as_handle()), Some(start));
    drop(child);
    assert_eq!(owner.observe(), Gone);
}
