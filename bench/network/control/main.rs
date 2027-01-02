//! Fixed-rate control and watch probes use real SQLite commits. The
//! scheduling clock never follows the completion of an earlier call.

mod control;
mod endpoint;
mod motion;
mod native;
mod subscriber;
mod watch;

use ito_contracts::Database;
use std::{
    thread,
    time::{Duration, Instant},
};

const RATE: usize = 100;
const TASKS: usize = 100;
const SLOTS: usize = ito_domain::Session::MAX_DOWNLOADS.get() as usize;
const RECORDS: usize = 10_000;
const TICK: Duration = Duration::from_millis(10);

fn wait_until(start: Instant, offset: Duration) -> Instant {
    let due = start.checked_add(offset).expect("bounded arrival");
    while let Some(wait) = due.checked_duration_since(Instant::now()) {
        thread::park_timeout(wait);
    }
    due
}

fn main() {
    let mut args = std::env::args().skip(1);
    assert_eq!(args.next().as_deref(), Some("--mode"));
    let mode = args.next().expect("scenario");
    let smoke = match args.next().as_deref() {
        Some("--smoke") => true,
        None => false,
        _ => panic!("unknown mode"),
    };
    assert!(args.next().is_none());
    let db = Database::temporary();
    let mut host = db.create();
    let client = host.client(1);
    match mode.as_str() {
        "fake" | "real" => control::run(&mut host, client, mode == "real", smoke),
        "retained" | "trimmed" => watch::run(&host, client, mode == "trimmed", smoke),
        _ => panic!("unknown scenario"),
    }
    host.close();
}
