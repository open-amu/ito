//! Keep the separate sample and stats commands for existing throughput consumers.

#[path = "../measurements.rs"]
mod measurements;

use super::Trial;

pub(super) fn sample(trial: &Trial) {
    let status = trial.driver.swarm(trial.binding).expect("observe");
    assert!(status.encrypted_peers == 0 && !status.upload_fault);
    println!(
        "sample {} {} 0 {}",
        status.accepted_bytes, status.uploaded_bytes, status.plaintext_peers
    );
}

pub(super) fn counters(trial: &Trial) {
    let disk = trial
        .driver
        .disk_stats(trial.binding)
        .expect("disk telemetry");
    let turns = trial
        .driver
        .owner_turns(trial.binding)
        .expect("owner telemetry");
    println!("stats {}", measurements::encode(&disk, &turns));
}
