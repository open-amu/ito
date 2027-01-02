//! A fork can carry another test's open file descriptions until exec.
//! Allow concurrent leases, but start child fixtures only between leases.
//! Release the mutex after spawning, before waiting for any child action.

use std::process::{Command, Output, Stdio};
use std::sync::{Condvar, Mutex, MutexGuard};

static LIVE: Mutex<usize> = Mutex::new(0);
static IDLE: Condvar = Condvar::new();

#[must_use]
pub(crate) struct Pins(());

impl Pins {
    pub(crate) fn enter() -> Self {
        *LIVE.lock().expect("lease count") += 1;
        Self(())
    }
}

impl Drop for Pins {
    fn drop(&mut self) {
        let mut live = LIVE.lock().expect("lease count");
        *live -= 1;
        if *live == 0 {
            IDLE.notify_all();
        }
    }
}

pub(crate) fn before_spawn(on_wait: impl FnOnce()) -> MutexGuard<'static, usize> {
    let live = LIVE.lock().expect("lease count");
    if *live != 0 {
        on_wait();
    }
    IDLE.wait_while(live, |count| *count != 0)
        .expect("no leases")
}

pub(crate) fn output(command: &mut Command) -> Output {
    let quiet = before_spawn(|| {});
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("child");
    drop(quiet);
    child.wait_with_output().expect("child output")
}
