//! Keep the separate sample and stats commands for existing throughput consumers.

#[path = "../measurements.rs"]
mod measurements;

use super::Trial;
use ito_ports::files::ManagedWrite;

pub(super) fn snapshot<W: ManagedWrite>(trial: &Trial<W>) {
    let observed = trial
        .driver
        .transfer_snapshot(trial.binding)
        .expect("transfer observation");
    measurements::snapshot(observed);
}

pub(super) fn sample<W: ManagedWrite>(trial: &Trial<W>) {
    let status = trial.driver.swarm(trial.binding).expect("observe");
    assert!(status.encrypted_peers == 0 && !status.upload_fault);
    println!(
        "sample {} {} 0 {}",
        status.accepted_bytes, status.uploaded_bytes, status.plaintext_peers
    );
}

pub(super) fn counters<W: ManagedWrite>(trial: &Trial<W>) {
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
