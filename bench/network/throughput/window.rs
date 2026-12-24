//! Commands are ordered by the supervisor's pipe. One reader thread owns
//! stdin and sends at most one pending command. A final exit or EOF joins
//! the reader. Only the owner opens payload access or performs file I/O.

use super::{MIB, RATE, Trial, poll};
use ito_contracts::Database;
use ito_domain::{SharingGoal, SharingPolicy};
use ito_libtorrent::LoopbackSwarm;
use ito_ports::sharing::SharingReply;
use std::{
    io::BufRead,
    sync::mpsc::{Receiver, TryRecvError, sync_channel},
    time::{Duration, Instant},
};

pub(super) fn run(mut args: impl Iterator<Item = String>) {
    let width: u32 = args.next().expect("piece").parse().expect("width");
    let bytes: u64 = args.next().expect("bytes").parse().expect("size");
    let magnet = args.next().expect("topic");
    let seconds: u64 = args.next().expect("seconds").parse().expect("duration");
    assert!([MIB, 4 * MIB].contains(&width));
    assert!((1..=384 << 30).contains(&bytes) && (1..=660).contains(&seconds));
    let ports: Vec<u16> = args.map(|port| port.parse().expect("port")).collect();
    assert!([1, 4].contains(&ports.len()));
    let permission = LoopbackSwarm::plaintext(&ports, RATE, RATE).expect("grant");
    let database = Database::temporary();
    let trial = Trial::with_swarm(database.create(), magnet, permission);
    let task = trial.select_bytes(width, bytes);
    let listener = poll("handshakes", || {
        let status = trial.driver.swarm(trial.binding).expect("policy");
        assert_eq!(status.encrypted_peers, 0);
        assert_eq!((status.download_limit, status.upload_limit), (RATE, RATE));
        assert!(!status.upload_enabled && status.accepted_bytes == 0);
        (status.plaintext_peers as usize == ports.len()).then_some(status.listen_port)
    });
    assert!(listener > 0);
    trial
        .driver
        .disk_stats(trial.binding)
        .expect("disk telemetry");
    trial
        .driver
        .owner_turns(trial.binding)
        .expect("service telemetry");
    println!("ready {listener} {}", ports.len());

    let (sender, commands) = sync_channel(1);
    let reader = std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let command = line.expect("supervisor");
            let last = command == "exit";
            if sender.send(command).is_err() || last {
                break;
            }
        }
    });
    let timeout = Duration::from_secs(seconds + 60);
    let mut active = false;
    let mut pump = false;
    let mut deadline = Instant::now() + timeout;
    loop {
        let command = next(&commands, &trial, pump, deadline);
        match command.as_str() {
            "sample" => sample(&trial),
            "stats" => counters(&trial),
            "go" | "hold" if !active => {
                active = true;
                pump = command == "go";
                deadline = Instant::now() + timeout;
                trial.driver.start_transfer(&task).expect("start");
            }
            "complete" if active && pump => {
                loop {
                    assert!(Instant::now() < deadline);
                    let actual = trial.driver.pump(trial.binding).expect("prepare");
                    assert!(!actual.needs_recheck && actual.loss_epoch == 0);
                    if actual.checked
                        && actual.idle
                        && trial
                            .driver
                            .swarm(trial.binding)
                            .expect("health")
                            .accepted_bytes
                            == bytes
                    {
                        break;
                    }
                }
                authorize(&trial);
                pump = false;
                deadline = Instant::now() + timeout;
                sample(&trial);
            }
            "serve" if active => {
                deadline = Instant::now() + timeout;
                pump = true;
            }
            "retire" => break,
            _ => panic!("invalid command"),
        }
    }
    trial.close(3);
    assert_eq!(database.totals().claims, 0);
    println!("retired");
    assert_eq!(commands.recv_timeout(timeout).expect("retire"), "exit");
    reader.join().expect("reader");
}

fn next(commands: &Receiver<String>, trial: &Trial, pump: bool, deadline: Instant) -> String {
    if !pump {
        return commands
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("supervisor");
    }
    loop {
        match commands.try_recv() {
            Ok(command) => return command,
            Err(TryRecvError::Disconnected) => panic!("abandoned candidate"),
            Err(TryRecvError::Empty) => {}
        }
        assert!(Instant::now() < deadline);
        let observed = trial.driver.pump(trial.binding).expect("service page");
        assert!(!observed.needs_recheck && observed.loss_epoch == 0);
    }
}

fn sample(trial: &Trial) {
    let status = trial.driver.swarm(trial.binding).expect("observe");
    assert!(status.encrypted_peers == 0 && !status.upload_fault);
    println!(
        "sample {} {} 0 {}",
        status.accepted_bytes, status.uploaded_bytes, status.plaintext_peers
    );
}

fn authorize(trial: &Trial) {
    let worker = trial.host.checkpoints(&trial.driver);
    assert!(
        worker
            .completion(trial.binding)
            .expect("completion")
            .all_verified()
    );
    worker
        .configure_sharing(trial.binding, SharingPolicy::Seed(SharingGoal::CONTINUOUS))
        .expect("policy");
    let reply = poll("sharing", || {
        let reply = worker.drive_sharing(trial.binding).expect("authorize");
        (reply != SharingReply::Pending).then_some(reply)
    });
    assert_eq!(reply, SharingReply::Active);
}

fn counters(trial: &Trial) {
    let disk = trial
        .driver
        .disk_stats(trial.binding)
        .expect("disk telemetry");
    let turns = trial
        .driver
        .owner_turns(trial.binding)
        .expect("owner telemetry");
    let fields = [
        disk.queued,
        disk.queue_peak,
        disk.jobs,
        disk.queue_ns,
        disk.throttles,
        disk.throttled_ns,
        disk.upload_hits,
        disk.upload_misses,
        disk.write_bytes,
        disk.read_bytes,
        disk.upload_bytes,
        turns.interval_ns,
        turns.peak_interval_ns,
        turns.service_ns,
        turns.peak_service_ns,
    ];
    let raw: Vec<_> = fields
        .iter()
        .chain(turns.batches.iter())
        .map(u64::to_string)
        .collect();
    println!("stats {}", raw.join(" "));
}
