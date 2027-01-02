//! One synthetic loopback source and at most one sink. Optional playback
//! uses the active file. Control traffic targets a second physical binding.

mod arrival;
mod controls;
#[path = "../control/endpoint.rs"]
#[allow(dead_code)]
mod endpoint;
#[path = "../measurements.rs"]
mod measurements;
#[path = "../control/native.rs"]
mod native;
mod playback;
#[path = "../session.rs"]
#[allow(dead_code)]
mod session;
mod window;

use endpoint::Endpoint;
use ito_contracts::Database;
use ito_domain::{SharingGoal, SharingPolicy};
use ito_libtorrent::LoopbackSwarm;
use ito_ports::sharing::SharingReply;
use session::{MIB, Trial, poll};
use std::io::BufRead;

struct Plan {
    seconds: u32,
    width: u32,
    length: u64,
    rate: u32,
    duplex: bool,
    playback: bool,
    controls: bool,
    waiting: bool,
}

impl Plan {
    fn parse(args: &mut impl Iterator<Item = String>) -> Self {
        let mode = args.next().expect("mode");
        let seconds = args.next().expect("duration").parse().expect("seconds");
        let width = args.next().expect("width").parse().expect("piece size");
        assert!(matches!(
            mode.as_str(),
            "download" | "duplex" | "playback" | "control"
        ));
        assert!([MIB, MIB * 4].contains(&width) && (1..=660).contains(&seconds));
        let profile = args.next();
        let (length, rate) = match profile.as_deref() {
            Some("full") => (64 << 30, 512 * MIB),
            Some("smoke") if seconds == 5 => (256 << 20, 16 * MIB),
            // Spread piece choices over a wide file without transferring it all.
            Some("mixed" | "mixed-wait") if seconds == 4 && width == MIB => {
                assert!(matches!(mode.as_str(), "duplex" | "playback"));
                (1 << 30, 16 * MIB)
            }
            _ => panic!("invalid calibration"),
        };
        Self {
            seconds,
            width,
            length,
            rate,
            duplex: mode != "download",
            playback: mode == "playback" || mode == "control",
            controls: mode == "control",
            waiting: profile.as_deref() == Some("mixed-wait"),
        }
    }
}

fn authorize(trial: &Trial) -> ito_domain::Selection {
    let worker = trial.host.checkpoints(&trial.driver);
    let grant = worker
        .configure_sharing(
            trial.binding,
            SharingPolicy::Always(SharingGoal::CONTINUOUS),
        )
        .expect("concurrent upload");
    let reply = poll("grant", || {
        let state = worker.drive_sharing(trial.binding).expect("share");
        (state != SharingReply::Pending).then_some(state)
    });
    assert_eq!(reply, SharingReply::Active);
    grant.selection().clone()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let plan = Plan::parse(&mut args);
    let port = args.next().expect("source").parse().expect("port");
    let topic = args.next().expect("topic");
    assert!(args.next().is_none());
    let db = Database::temporary();
    let permission = LoopbackSwarm::plaintext(&[port], plan.rate, plan.rate).expect("permission");
    let mut trial = Trial::with_swarm(db.create(), topic, permission);
    let task = trial.select_bytes(plan.width, plan.length);
    let companion = plan.controls.then(|| {
        let old = trial.host.session;
        let endpoint = Endpoint::physical(&mut trial.host, trial.client, 91, &trial.root);
        trial.host.session = old;
        endpoint
    });
    let initial = poll("source", || {
        let status = trial.driver.swarm(trial.binding).expect("handshake");
        assert_eq!(status.encrypted_peers, 0);
        assert_eq!(
            (status.download_limit, status.upload_limit),
            (Some(plan.rate), Some(plan.rate))
        );
        assert!(!status.upload_enabled && status.accepted_bytes == 0);
        (status.plaintext_peers == 1).then_some(status)
    });
    // Version two returns one combined reply per observation. Never probe
    // an older process with an unsupported command after timing has begun.
    println!("ready {} 1 2", initial.listen_port);
    let mut lines = std::io::stdin().lock().lines();
    let mut command = || lines.next().expect("supervisor").expect("command");
    // The initial sample enables owner accounting before any transfer.
    assert_eq!(command(), "snapshot");
    window::snapshot(&trial);
    let pump = match (command().as_str(), plan.waiting) {
        ("go", false) | ("wait", true) => true,
        ("hold", false) => false,
        _ => panic!("unknown service mode"),
    };
    trial.driver.start_transfer(&task).expect("transfer");
    let selection = plan.duplex.then(|| authorize(&trial));
    window::run(
        &trial,
        &plan,
        selection.as_ref(),
        companion,
        pump,
        &mut command,
    );
    assert_eq!(command(), "retire");
    trial.close(3);
    assert_eq!(db.totals().claims, 0);
    println!("retired");
    assert_eq!(command(), "exit");
}
