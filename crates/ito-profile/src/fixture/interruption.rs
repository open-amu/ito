//! Use one kill proof on both sides of a durable file operation.
//! A broken pipe or normal return is never evidence of forced termination.

use crate::barrier;
use crate::{ManagedProfile, ProfileError, ProfileOptions, StoreFailure};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::sync_channel,
    thread,
    time::Duration,
};

const MARKER: &str = "ITO_PROFILE_FILE_BARRIER";

pub(crate) fn hold() -> ! {
    println!("\n{MARKER}");
    std::io::stdout().flush().expect("publish");
    barrier::hold_until_killed()
}

pub(crate) fn kill(command: &mut Command) {
    let mut process = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("child");
    let stdout = process.stdout.take().expect("pipe");
    let (send, receive) = sync_channel(1);
    let read = thread::spawn(move || {
        let mut lines = BufReader::new(stdout).lines();
        for line in lines.by_ref() {
            if line.expect("output") == MARKER {
                send.send(()).expect("signal");
                #[cfg(windows)]
                barrier::reject_normal_exit(lines);
                return;
            }
        }
    });
    if let Err(error) = receive.recv_timeout(Duration::from_secs(45)) {
        barrier::reap(&mut process);
        read.join().expect("read pipe");
        panic!("missed file barrier: {error:?}");
    }
    barrier::kill_at_barrier(&mut process);
    read.join().expect("read exit frame");
}

pub(crate) fn reopen_after_kill(root: &Path) -> ManagedProfile {
    barrier::retry_busy(
        || {
            ManagedProfile::open(ProfileOptions::new(
                root.join("db").join("tasks.db"),
                root.join("output"),
            ))
        },
        |error| *error == ProfileError::Storage(StoreFailure::Busy),
    )
    .expect("reopen after kill")
}
