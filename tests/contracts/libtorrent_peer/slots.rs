//! Limit concurrent in-process trials before allocating native sessions.
//! Checkpoint supervisors own no session in this process.

use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};

// ITO_LT_MAX_SESSIONS is a process limit shared across test threads.
static FREE: Mutex<u8> = Mutex::new(ito_domain::Session::MAX_DOWNLOADS.get());
static CHANGED: Condvar = Condvar::new();

pub(super) struct Slot(());

impl Slot {
    pub(super) fn acquire() -> Self {
        let available = FREE.lock().expect("native session slots");
        let (mut free, _) = CHANGED
            .wait_timeout_while(available, Duration::from_secs(120), |free| *free == 0)
            .expect("wait for native session");
        if *free == 0 {
            drop(free);
            panic!("no trial finished");
        }
        *free -= 1;
        Slot(())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *FREE.lock().expect("native session slots") += 1;
        CHANGED.notify_one();
    }
}
