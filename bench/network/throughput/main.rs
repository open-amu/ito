//! One explicitly authorized loopback writer per process. The supervisor owns the private
//! directory, the deadlines on both pipes and the full-transfer byte comparison.

#[cfg(windows)]
mod checkpoint;
mod dispatch;
mod reuse;
#[path = "../session.rs"]
mod session;
mod telemetry;
mod transfer;
mod window;

use ito_contracts::Database;
use session::{LENGTH, MIB, Trial, poll};

const RATE: u32 = 512 * MIB;

enum Mode {
    Standard,
    Seed,
    Pressure,
    Reuse,
}

impl Mode {
    // Keep setup downloads identical when raising only the scored upload limit.
    fn limits(&self) -> (u32, u32) {
        match self {
            Self::Standard => (RATE, RATE),
            Self::Seed => (RATE, 1024 * MIB),
            Self::Pressure | Self::Reuse => (1024 * MIB, 1024 * MIB),
        }
    }

    fn diagnostic(&self) -> bool {
        match self {
            Self::Standard | Self::Seed => false,
            Self::Pressure | Self::Reuse => true,
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let first = args.next().expect("mode or piece length");
    // Run self-tests in their own process to keep the measured RSS clean.
    if first == "verify-reuse" {
        assert!(args.next().is_none());
        return reuse::verify();
    }
    #[cfg(windows)]
    if first == "checkpoints" {
        return checkpoint::run(args);
    }
    if first == "window" {
        return window::run(args, Mode::Standard);
    }
    if first == "seed-window" {
        return window::run(args, Mode::Seed);
    }
    if first == "pressure" {
        return window::run(args, Mode::Pressure);
    }
    if first == "reuse" {
        return window::run(args, Mode::Reuse);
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
