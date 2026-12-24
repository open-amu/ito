//! One explicitly authorized loopback writer per process. The supervisor owns the private
//! directory, the deadlines on both pipes and the final byte comparison.

#[path = "../session.rs"]
mod session;
mod telemetry;
mod transfer;
mod window;

use ito_contracts::Database;
use session::{LENGTH, MIB, Trial, poll};

const RATE: u32 = 512 * MIB;

fn main() {
    let mut args = std::env::args().skip(1);
    let first = args.next().expect("mode or piece length");
    if first == "window" {
        return window::run(args);
    }
    let width: u32 = first.parse().expect("piece size");
    assert!([MIB, MIB * 4].contains(&width));
    let port = args.next().expect("source").parse().expect("port");
    let magnet = args.next().expect("magnet");
    assert!(args.next().is_none());
    let database = Database::temporary();
    let trial = Trial::open(database.create(), port, magnet, RATE, RATE);
    let task = trial.select(width);
    trial.transfer(&task, (LENGTH / u64::from(width)) as u32);
    trial.close(3);
    assert_eq!(database.totals().claims, 0);
}
