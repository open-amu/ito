//! Native change-of-selection measurements use the same SQLite command
//! protocol and managed file locks as a normal host.

mod fixture;
mod integrity;
mod interruption;
mod observed;
mod probe;
mod timing;

use std::{
    io::{self, Read, Write},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(120);
const LENGTH: u64 = 64 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Staging,
    Reset,
    Recheck,
    Complete,
}

#[derive(Clone, Copy)]
struct Scenario {
    width: u32,
    retained_percent: u32,
    pump: bool,
}

impl Scenario {
    fn pieces(self) -> u32 {
        u32::try_from(LENGTH / u64::from(self.width)).expect("bounded pieces")
    }

    fn retained_bytes(self) -> u64 {
        LENGTH * u64::from(self.retained_percent) / 100
    }
}

fn gate(name: &str) {
    println!("{name}");
    io::stdout().flush().expect("send measurement marker");
    let mut reply = [0];
    io::stdin().read_exact(&mut reply).expect("host response");
    assert_eq!(reply, [b'+']);
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(matches!(args.len(), 4 | 6));
    let scenario = Scenario {
        width: args[0].parse().expect("piece bytes"),
        retained_percent: args[1].parse().expect("percent"),
        pump: match args[2].as_str() {
            "owner" => false,
            "pump" => true,
            _ => panic!("advance mode"),
        },
    };
    assert!([1 << 20, 4 << 20].contains(&scenario.width));
    assert!([0, 25, 75].contains(&scenario.retained_percent));
    let target = match args[3].as_str() {
        "stage" => Stage::Staging,
        "reset" => Stage::Reset,
        "recheck" => Stage::Recheck,
        "measure" => Stage::Complete,
        _ => panic!("stop point"),
    };
    if target != Stage::Complete {
        assert!(scenario.retained_percent > 0);
        if args.len() == 6 {
            interruption::child(scenario, target, &args[4], &args[5]);
        }
    }
    assert_eq!(args.len(), 4);
    gate("ready");
    if target == Stage::Complete {
        timing::measure(scenario);
    } else {
        interruption::kill(&args, scenario);
    }
    gate("closed");
}
