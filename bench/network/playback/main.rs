//! Drive a real encrypted loopback transfer, then read through SQLite,
//! reader pins, range planning and the native piece-verification path.

mod baseline;
mod playback;
mod pump;
#[path = "../session.rs"]
mod session;
mod transfer;

use ito_contracts::Database;
use session::{MIB, Trial};

const DOWN: u32 = 16 * MIB;
const UP: u32 = 4 * MIB;

fn main() {
    let mut args = std::env::args().skip(1);
    let kind = args.next().expect("experiment or piece length");
    if kind == "baseline" {
        return baseline::run(args);
    }
    let width: u32 = kind.parse().expect("piece length");
    assert!([16384, MIB, MIB * 4].contains(&width));
    let port = args.next().expect("source").parse().expect("port");
    let magnet = args.next().expect("magnet");
    let sharing = match args.next().as_deref() {
        Some("off") => false,
        Some("seed") => true,
        _ => panic!("invalid sharing scenario"),
    };
    let rounds: u32 = args.next().expect("rounds").parse().expect("count");
    assert!((1..=1000).contains(&rounds) && args.next().is_none());

    let database = Database::temporary();
    let trial = Trial::open(database.create(), port, magnet, DOWN, UP);
    let selected = trial.select(width);
    let granted = std::time::Instant::now();
    let mut transfer = transfer::Transfer::start(&trial, sharing, &selected);
    transfer.download(granted);
    playback::measure(&mut transfer, &selected, width, 0..=0);
    pump::drive(&mut transfer, |transfer| {
        playback::measure(transfer, &selected, width, 1..=rounds);
    });
    transfer.pause();
    trial.close(4);
    assert_eq!(database.totals().claims, 0);
    println!("closed");
}
