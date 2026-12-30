//! Crash barriers keep the owner alive until the supervisor has inspected the profile.

mod reopen;
#[cfg(unix)]
mod unix;

use super::super::tests::Fixed;
use super::*;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const READY: &str = "INHERITED";
const LIMIT: Duration = Duration::from_secs(30);

fn barrier() -> ! {
    println!("\n{READY}");
    io::stdout().flush().expect("barrier");
    let _ = io::stdin().read_exact(&mut [0]);
    println!("\nOWNER RETURNED");
    io::stdout().flush().expect("unexpected return");
    panic!("expected termination");
}

pub(crate) fn cut(point: &str) {
    if env::var("ITO_EXIT_CUT").as_deref() == Ok(point) {
        barrier();
    }
}

// A forced exit alone cannot detect a missing sync. At the selected write,
// let the real sync syscall fail on a pipe after the bytes have landed.
thread_local! {
    static FAIL_SYNC: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

pub(super) fn sync_target(file: &File, point: &str) -> io::Result<File> {
    if FAIL_SYNC.get() == Some(point) {
        FAIL_SYNC.set(None);
        let (read, _) = io::pipe()?;
        #[cfg(windows)]
        return Ok(std::os::windows::io::OwnedHandle::from(read).into());
        #[cfg(unix)]
        return Ok(std::os::fd::OwnedFd::from(read).into());
    }
    file.try_clone()
}
