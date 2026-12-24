//! Shared wire order for disk counters and owner-turn histograms.

use ito_libtorrent::{DiskStats, OwnerTurns, TransferSnapshot};

pub(super) fn encode(disk: &DiskStats, turns: &OwnerTurns) -> String {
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
    raw.join(" ")
}

pub(super) fn snapshot(observed: TransferSnapshot) {
    let status = observed.swarm;
    assert!(status.encrypted_peers == 0 && !status.upload_fault);
    println!(
        "snapshot {} {} 0 {} {}",
        status.accepted_bytes,
        status.uploaded_bytes,
        status.plaintext_peers,
        encode(&observed.disk, &observed.turns)
    );
}
