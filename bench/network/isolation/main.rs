//! Each injection has a pipe barrier and a live independent control target.
//! Success requires physical stop, claim release and durable receipt replay.

mod disk;
mod imports;
mod live;
#[path = "../session.rs"]
#[allow(dead_code)]
mod session;

use live::Live;
use session::{LENGTH, MIB, poll};
use std::time::Instant;

fn barrier(message: &str) {
    println!("{message}");
    let mut command = String::new();
    std::io::stdin()
        .read_line(&mut command)
        .expect("supervisor");
    assert_eq!(command, "go\n");
}

fn disconnect(healthy: Live, port: u16, magnet: String) {
    let victim = Live::open("interrupted", port, magnet, 6, false);
    assert_ne!(
        victim.trial.host.session.instance,
        healthy.trial.host.session.instance
    );
    let progress = victim.downloaded();
    assert!((u64::from(MIB)..LENGTH).contains(&progress));
    barrier(&format!("cut {progress}"));
    let start = Instant::now();
    let after = poll("source disconnect", || {
        let bytes = victim.downloaded();
        let peers = victim
            .trial
            .driver
            .swarm(victim.trial.binding)
            .expect("physical peers");
        (peers.encrypted_peers == 0).then_some(bytes)
    });
    let detected = start.elapsed().as_nanos();
    assert!((progress..LENGTH).contains(&after));
    let stop = healthy.stop();
    let retired = victim.stop();
    println!(
        "disconnect {after} {detected} {} {}",
        retired.accepted, retired.drained
    );
    victim.verify(retired, &[], &[]);
    healthy.finish(stop, &[], &[]);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().expect("injection");
    let smoke = match args.next().as_deref() {
        Some("smoke") => true,
        Some("full") => false,
        _ => panic!("missing workload"),
    };
    let port = args.next().expect("port").parse().expect("port number");
    let magnet = args.next().expect("topic");
    let healthy = Live::open(
        "healthy",
        port,
        magnet.clone(),
        9,
        smoke && mode == "import",
    );
    match mode.as_str() {
        "disk" => disk::exercise(healthy, args.next().expect("disposable mount")),
        "disconnect" => {
            let other = args
                .next()
                .expect("second source")
                .parse()
                .expect("second port");
            assert_ne!(port, other);
            disconnect(healthy, other, magnet);
        }
        "import" => imports::exercise(healthy, smoke),
        _ => panic!("unknown injection"),
    }
    assert!(args.next().is_none());
    println!("closed");
}
