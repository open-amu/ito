//! Only the supervisor survives all host processes. Each replacement must
//! independently verify the original bytes before the seed opens its gate.

#[path = "checkpoint/capture.rs"]
mod capture;
#[path = "offline/exit.rs"]
mod exit;
#[path = "checkpoint/finish.rs"]
mod finish;
#[path = "checkpoint/history.rs"]
mod history;
#[path = "checkpoint/inherited.rs"]
mod inherited;
#[path = "checkpoint/metadata.rs"]
mod metadata;
#[path = "checkpoint/playback.rs"]
mod playback;
#[path = "checkpoint/process.rs"]
mod process;
#[path = "checkpoint/restart.rs"]
mod restart;
#[path = "checkpoint/seeding.rs"]
mod seeding;
#[path = "checkpoint/session.rs"]
mod session;
#[path = "checkpoint/sharing.rs"]
mod sharing;

use super::{
    layout::{self, Format},
    poll,
    seed::FIRST_AVAILABLE,
    swarm::{Network, Peers, Source},
    targets,
};
use ito_contracts::Database;
use ito_fs::{Root, WriteHandle};
use ito_ports::{files::FileStore, store::StoreFailure};
use process::{Cut, Launch, Origin, Role};
use std::{
    fs::OpenOptions,
    net::{Ipv4Addr, TcpListener},
    path::Path,
};

#[derive(Clone, Copy, Debug)]
enum Mutation {
    None,
    Corrupt,
    Truncate,
    BeforeRead,
}

// Keep every file identity intact. The earlier checkpoint cannot certify
// a changed byte, an empty hole or an unexpected EOF.
fn damage(directory: &Path, mutation: Mutation) {
    let payload = &layout::payloads(directory, 1)[0];
    let file = OpenOptions::new()
        .write(true)
        .open(payload)
        .expect("same inode");
    let last = file.metadata().expect("stored piece").len() - 1;
    match mutation {
        Mutation::Corrupt | Mutation::BeforeRead => crate::corrupt_byte(&file, last),
        Mutation::Truncate => file.set_len(last).expect("shorten"),
        Mutation::None => unreachable!(),
    }
    file.sync_all().expect("persist external change");
}

fn interrupt(format: Format, origin: Origin, cuts: &[Cut], mutation: Mutation) {
    exercise(format, origin, cuts, mutation, Network::Direct);
}

fn exercise(format: Format, origin: Origin, cuts: &[Cut], mutation: Mutation, network: Network) {
    eprintln!(
        "checkpoint {} {network:?} {origin:?} {cuts:?} {mutation:?}",
        format.argument()
    );
    let (mut peers, magnet) = Peers::launch(format, network);
    let database = Database::temporary();
    let host = database.create();
    let profile = host.history.profile;
    let client = host.client(1);
    let workspace = ito_contracts::ManagedDir::new().expect("private root");
    let path = workspace.path().canonicalize().expect("root path");
    let root = Root::register(&path, profile).expect("register");
    let receipt = host
        .files(&root)
        .create(client.create(1, 2, 3), &targets())
        .expect("base claims");
    let manifest = host
        .store
        .manifest(host.history, receipt.task)
        .expect("group");
    let directory = path.join(manifest.name());
    root.close();
    host.close();

    let mut launch = Launch {
        database: &database.path(),
        directory: &path,
        task: receipt.task,
        source: peers.source(),
        drained: matches!(
            origin,
            Origin::Pause | Origin::Shutdown | Origin::SharingShutdown
        ),
        magnet: &magnet,
        format,
    };
    let exclusive = || {
        assert!(matches!(
            WriteHandle::attach(&path, profile, &manifest),
            Err(StoreFailure::Busy)
        ));
    };
    let mut first = launch.spawn(Role::Capture(origin));
    if let Network::Swarm = network {
        first.expect("selected");
        peers.assert_fenced();
        first.proceed();
    }
    match origin {
        Origin::Pause | Origin::Periodic | Origin::Sharing => {
            first.expect(if launch.drained { "saved" } else { "unclaimed" });
            exclusive();
            if matches!(mutation, Mutation::BeforeRead) {
                let detected = match origin {
                    Origin::Periodic => "suspect",
                    Origin::Sharing => "upload fault",
                    Origin::Pause | Origin::Shutdown | Origin::SharingShutdown => {
                        panic!("expected a running checkpoint")
                    }
                };
                assert!(matches!(network, Network::Swarm) && cuts.is_empty());
                format.check_partial_group(&directory, launch.source.initial());
                damage(&directory, mutation);
                first.proceed();
                first.expect(detected);
                exclusive();
            }
            first.kill(&path, profile, &manifest);
        }
        Origin::Shutdown | Origin::SharingShutdown => {
            first.expect("closed");
            // The original process and driver wrapper are still alive.
            // Process exit cannot be the reason these locks are free.
            WriteHandle::attach(&path, profile, &manifest)
                .expect("unlocked group")
                .close()
                .expect("give back test pins");
            first.finish();
        }
    }
    if !matches!(mutation, Mutation::BeforeRead) {
        format.check_partial_group(&directory, launch.source.initial());
    }
    history::check(&database, origin, 1, false);
    // Only source B can serve the next host. Both original contributions
    // must be accounted for before the supervisor retires A.
    let mut peers = peers.disconnect_first(&magnet);
    launch.source = peers.source();

    for (index, &cut) in cuts.iter().enumerate() {
        // A silent loopback listener makes a missing v2 proof deterministic.
        // The next host gets the real peer only after the old one is dead.
        let silent = matches!(cut, Cut::Bound)
            .then(|| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("silent metadata peer"));
        let source = silent.as_ref().map_or(launch.source, |listener| {
            Source::Direct(listener.local_addr().expect("loopback port").port())
        });
        let interrupted = Launch { source, ..launch }.spawn(Role::Interrupt(cut));
        interrupted.expect("rechecking");
        exclusive();
        format.check_partial_group(&directory, launch.source.initial());
        interrupted.kill(&path, profile, &manifest);
        drop(silent);
        history::check(&database, origin, index as u64 + 2, false);
    }

    if matches!(mutation, Mutation::Corrupt | Mutation::Truncate) {
        damage(&directory, mutation);
    }
    let last = launch.spawn(Role::Restart);
    last.expect(match mutation {
        Mutation::None => "verified",
        Mutation::Corrupt | Mutation::Truncate | Mutation::BeforeRead => "missing",
    });
    exclusive();
    let generation = cuts.len() as u64 + 2;
    history::check(&database, origin, generation, true);
    // Until the parent observes that exact verdict, no other piece is
    // available. The replacement cannot accidentally finish a fresh copy.
    peers.publish_remaining();
    last.finish();
    peers.close();

    let totals = database.totals();
    assert_eq!(
        (totals.tasks, totals.executions, totals.claims),
        (1, generation, 0)
    );
    let host = database.reopen();
    let task = host.snapshot(host.client(1).scope, receipt.task);
    assert!(task.is_released());
    assert_eq!(task.execution().generation.get(), generation);
    host.close();
    format.check_download(&directory);
}

#[test]
fn interrupted_transfers_rehash_saved_pieces_before_resuming() {
    if process::worker() {
        return;
    }
    for format in [Format::V1, Format::V2, Format::Hybrid] {
        interrupt(format, Origin::Pause, &[], Mutation::None);
    }
    interrupt(Format::V1, Origin::Pause, &[], Mutation::Truncate);
    interrupt(Format::V2, Origin::Pause, &[], Mutation::Corrupt);
    interrupt(Format::Hybrid, Origin::Pause, &[], Mutation::Corrupt);
}

#[test]
fn a_kill_after_binding_without_waiting_for_v2_piece_proofs_keeps_the_original_candidates() {
    interrupt(Format::V2, Origin::Periodic, &[Cut::Bound], Mutation::None);
}

#[test]
fn a_kill_after_pausing_before_selection_keeps_the_original_candidates() {
    interrupt(Format::V2, Origin::Pause, &[Cut::Paused], Mutation::None);
}

#[test]
fn a_kill_after_sending_the_inherited_selection_requires_a_fresh_readback() {
    interrupt(
        Format::V2,
        Origin::Periodic,
        &[Cut::Selecting],
        Mutation::None,
    );
}

#[test]
fn repeated_kills_during_recheck_keep_the_original_checkpoint_and_reject_changed_bytes() {
    interrupt(
        Format::V2,
        Origin::Pause,
        &[Cut::Submitted, Cut::Verified],
        Mutation::Corrupt,
    );
}

#[test]
fn a_kill_after_a_failed_playback_read_requires_rechecking_and_replacing_only_the_bad_piece() {
    exercise(
        Format::V2,
        Origin::Periodic,
        &[],
        Mutation::BeforeRead,
        Network::Swarm,
    );
}

#[test]
fn a_kill_after_an_upload_fault_preserves_the_meter_but_never_reopens_the_old_grant() {
    exercise(
        Format::V1,
        Origin::Sharing,
        &[],
        Mutation::BeforeRead,
        Network::Swarm,
    );
}

#[test]
fn a_kill_with_waiting_readers_and_an_unclaimed_reply_requires_new_playback_grants() {
    interrupt(Format::V1, Origin::Periodic, &[], Mutation::None);
}

#[test]
fn a_kill_after_a_running_checkpoint_preserves_run_through_recheck_and_completion() {
    interrupt(
        Format::Hybrid,
        Origin::Periodic,
        &[Cut::Submitted],
        Mutation::None,
    );
}

#[test]
fn a_clean_shutdown_flushes_running_progress_inside_the_cooldown_and_releases_its_pins() {
    interrupt(Format::Hybrid, Origin::Shutdown, &[], Mutation::None);
}

#[test]
fn two_encrypted_sources_handoff_one_selection_to_the_surviving_peer() {
    for format in [Format::V1, Format::V2, Format::Hybrid] {
        exercise(format, Origin::Pause, &[], Mutation::None, Network::Swarm);
    }
}

#[test]
fn a_repeated_kill_and_a_changed_piece_require_a_fresh_download_from_the_survivor() {
    exercise(
        Format::V2,
        Origin::Periodic,
        &[Cut::Verified],
        Mutation::Corrupt,
        Network::Swarm,
    );
    exercise(
        Format::V1,
        Origin::Shutdown,
        &[],
        Mutation::Truncate,
        Network::Swarm,
    );
}

#[test]
fn only_a_drained_sharing_checkpoint_preserves_the_ratio_and_permits_new_uploads() {
    for origin in [Origin::Sharing, Origin::SharingShutdown] {
        exercise(Format::V1, origin, &[], Mutation::None, Network::Swarm);
    }
}
