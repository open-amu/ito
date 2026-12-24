//! Keep one real serving binding live among sealed cold records. The
//! supervisor requests each bounded cycle and owns the process deadline.

mod cycle;
#[path = "../control/native.rs"]
mod native;
mod records;
#[path = "../session.rs"]
#[allow(dead_code)]
mod session;

use ito_contracts::Database;
use session::{LENGTH, MIB, Trial, poll};
use std::io::BufRead;

fn main() {
    let mut args = std::env::args().skip(1);
    let count = args.next().expect("records").parse().expect("count");
    assert!([100, 1000].contains(&count));
    let port = args.next().expect("source").parse().expect("port");
    let magnet = args.next().expect("topic");
    assert!(args.next().is_none());

    let database = Database::temporary();
    let trial = records::start(&database, count, port, magnet);
    let initial = trial.driver.swarm(trial.binding).expect("seed");
    assert!(initial.upload_enabled && initial.eligible && initial.uploaded_bytes == 0);
    let mut passes = 0u64;
    let mut commands = std::io::stdin().lock().lines();
    while let Some(command) = commands.next() {
        match command.expect("supervisor").as_str() {
            "cycle" => {
                cycle::observe(&trial, count);
                println!("released");
            }
            "send" => {
                passes += 1;
                let expected = LENGTH.checked_mul(passes).expect("bounded transfers");
                poll("transmit", || {
                    let sample = trial.driver.pump(trial.binding).expect("disk");
                    assert!(sample.checked && !sample.needs_recheck && sample.loss_epoch == 0);
                    let swarm = trial.driver.swarm(trial.binding).expect("authority");
                    assert!(swarm.upload_enabled && !swarm.upload_fault);
                    assert!(swarm.uploaded_bytes <= expected);
                    (swarm.uploaded_bytes == expected && swarm.upload_pending == 0).then_some(())
                });
                println!("uploaded {expected}");
            }
            "idle" => {
                let reading = poll("drain peer", || {
                    let actual = trial.driver.swarm(trial.binding).expect("readback");
                    (actual.upload_pending == 0 && actual.plaintext_peers == 0).then_some(actual)
                });
                assert!(reading.upload_enabled && !reading.upload_fault);
                println!("idle");
            }
            "retire" => {
                trial.close(5);
                assert_eq!(database.totals().claims, count - 1);
                println!("retired");
                assert_eq!(commands.next().expect("exit").expect("pipe"), "exit");
                return;
            }
            _ => panic!("unknown seeding turn"),
        }
    }
    panic!("abandoned seeding fixture");
}
