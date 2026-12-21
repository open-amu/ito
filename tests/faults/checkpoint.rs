//! Only the supervisor survives all host processes. Each replacement must
//! independently verify the original bytes before the seed opens its gate.

#[path = "checkpoint/capture.rs"]
mod capture;
#[path = "checkpoint/finish.rs"]
mod finish;
#[path = "checkpoint/history.rs"]
mod history;
#[path = "checkpoint/inherited.rs"]
mod inherited;
#[path = "checkpoint/process.rs"]
mod process;
#[path = "checkpoint/restart.rs"]
mod restart;
#[path = "checkpoint/session.rs"]
mod session;

use super::{
    layout::{self, Format},
    poll,
    seed::{Availability, FIRST_AVAILABLE, Seed},
    targets,
};
use ito_contracts::Database;
use ito_fs::{Root, WriteHandle};
use ito_ports::{files::FileStore, store::StoreFailure};
use process::{Cut, Launch, Origin, Role};
use std::{
    fs::OpenOptions,
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::FileExt,
};

#[derive(Clone, Copy, Debug)]
enum Mutation {
    None,
    Corrupt,
    Truncate,
}

fn interrupt(format: Format, origin: Origin, cuts: &[Cut], mutation: Mutation) {
    eprintln!(
        "checkpoint {} {origin:?} {cuts:?} {mutation:?}",
        format.argument()
    );
    let (mut seed, port, magnet) = Seed::launch(format, Availability::Gated);
    let database = Database::temporary();
    let host = database.create();
    let profile = host.history.profile;
    let client = host.client(1);
    let workspace = tempfile::tempdir().expect("private root");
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

    let launch = Launch {
        database: &database.path(),
        directory: &path,
        task: receipt.task,
        port,
        magnet: &magnet,
        format,
    };
    let exclusive = || {
        assert!(matches!(
            WriteHandle::attach(&path, profile, &manifest),
            Err(StoreFailure::Busy)
        ));
    };
    let first = launch.spawn(Role::Capture(origin));
    match origin {
        Origin::Pause | Origin::Periodic => {
            first.expect("saved");
            exclusive();
            first.kill();
        }
        Origin::Shutdown => {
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
    format.check_partial(&directory, FIRST_AVAILABLE);
    history::check(&database, origin, 1, false);

    for (index, &cut) in cuts.iter().enumerate() {
        // A silent loopback listener makes a missing v2 proof deterministic.
        // The next host gets the real peer only after the old one is dead.
        let silent = matches!(cut, Cut::Bound)
            .then(|| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("silent metadata peer"));
        let port = silent.as_ref().map_or(launch.port, |listener| {
            listener.local_addr().expect("loopback port").port()
        });
        let interrupted = Launch { port, ..launch }.spawn(Role::Interrupt(cut));
        interrupted.expect("rechecking");
        exclusive();
        format.check_partial(&directory, FIRST_AVAILABLE);
        interrupted.kill();
        drop(silent);
        history::check(&database, origin, index as u64 + 2, false);
    }

    // Preserve every file identity. A correct token and an old checkpoint
    // cannot certify a changed byte, an empty hole or an unexpected EOF.
    if !matches!(mutation, Mutation::None) {
        let payload = &layout::payloads(&directory, 1)[0];
        let file = OpenOptions::new()
            .write(true)
            .open(payload)
            .expect("same inode");
        let last = file.metadata().expect("stored piece").len() - 1;
        match mutation {
            Mutation::Corrupt => file.write_all_at(&[0], last).expect("tamper"),
            Mutation::Truncate => file.set_len(last).expect("shorten"),
            Mutation::None => unreachable!(),
        }
        file.sync_all().expect("persist external change");
    }
    let last = launch.spawn(Role::Restart);
    last.expect(match mutation {
        Mutation::None => "verified",
        Mutation::Corrupt | Mutation::Truncate => "missing",
    });
    exclusive();
    let generation = cuts.len() as u64 + 2;
    history::check(&database, origin, generation, true);
    // Until the parent observes that exact verdict, no other piece is
    // available. The replacement cannot accidentally finish a fresh copy.
    seed.publish_remaining();
    last.finish();
    seed.close();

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
fn a_kill_after_a_running_checkpoint_preserves_run_through_recheck_and_completion() {
    interrupt(Format::V1, Origin::Periodic, &[], Mutation::None);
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
