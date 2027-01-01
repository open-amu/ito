//! Exercise the effective session budget on both sides of an encrypted
//! transfer. A settings readback alone cannot detect a stalled limiter.

use super::{
    Availability, Format, Libtorrent, LoopbackSwarm, Seed, Trial,
    receiver::{Request, request},
    sharing::apply,
};
use crate::{
    layout,
    transfer::{middle, wait_for_pieces},
};
use ito_domain::{
    FileId, NetworkCapabilities, NetworkCapability, NetworkContext, NetworkLimits, NetworkPolicy,
    NetworkSettings, Selection, SharingGoal, SharingPolicy, SourcePrivacy,
};
use ito_ports::sharing::SharingReply;
use std::time::{Duration, Instant};

fn maximum() -> NetworkLimits {
    let rate = i32::MAX as u32;
    let limits = NetworkLimits::new(Some(1), Some(rate), Some(rate)).expect("host budget");
    let tcp = NetworkCapability::OutboundTcp;
    let settings = NetworkSettings::new([tcp].into(), limits).expect("outbound");
    let policy = NetworkPolicy::initial()
        .configure(settings, Default::default())
        .expect("valid")
        .expect("change");
    let all = NetworkCapabilities::ALL;
    policy
        .evaluate(NetworkContext {
            build: all,
            driver: all,
            probe: all,
            source: all,
            user: all,
            privacy: SourcePrivacy::Public,
            output_authorized: true,
        })
        .settings()
        .limits()
        .expect("session allocation")
}

#[test]
fn the_largest_session_budget_allows_a_complete_download_and_upload_without_per_block_stalls() {
    let limits = maximum();
    let (mut seed, port, magnet) = Seed::launch(Format::V1, Availability::SecureFull);
    let swarm = LoopbackSwarm::new(
        &[port],
        limits.download().expect("finite download"),
        limits.upload().expect("finite upload"),
    )
    .expect("session rates");
    let trial = Trial::attach(|session, history, download, manifest| {
        Libtorrent::from_swarm(session, history, download, manifest, magnet, swarm, 256)
            .expect("encrypted swarm")
    });
    let choice = middle(&trial, Format::V1);
    let files = [1, 2, 3].map(|slot| FileId::new(slot).expect("v1 slot"));
    let full = Selection::new(choice.manifest(), choice.manifest_id(), &files).expect("all");
    let grant = trial.select(full);
    let status = trial.driver.swarm(trial.binding).expect("limits");
    assert_eq!(status.download_limit, limits.download());
    assert_eq!(status.upload_limit, limits.upload());
    assert_eq!(seed.uploaded(), 0);
    trial.driver.start_transfer(&grant).expect("download");
    let observed = wait_for_pieces(&trial, 0..34);
    let total = layout::check_complete_files(&trial.directory);
    assert_eq!(observed.network_bytes, total);
    assert_eq!(seed.uploaded(), total);
    seed.close();
    apply(
        &trial,
        SharingPolicy::Seed(SharingGoal::CONTINUOUS),
        SharingReply::Active,
    );
    let started = Instant::now();
    request(&trial, Request::Complete, total);
    let elapsed = started.elapsed();
    trial.retire();
    // The broken ceiling queues even a single block on every 500 ms tick.
    // Allow many ticks for the handshake and a loaded test machine.
    assert!(elapsed < Duration::from_secs(10), "upload took {elapsed:?}");
}
