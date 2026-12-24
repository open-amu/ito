//! Identical readback and cumulative counters for both throughput probes.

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
