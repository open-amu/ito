//! Only the supervisor survives both real hosts. All candidate bytes cross
//! a killed process, an independently opened profile and a new picker.

#[path = "checkpoint/process.rs"]
mod process;
#[path = "checkpoint/session.rs"]
mod session;
#[path = "checkpoint/worker.rs"]
mod worker;

use super::{
    layout::{self, Format},
    poll,
    seed::{Availability, FIRST_AVAILABLE, Seed},
    targets,
};
use ito_contracts::Database;
use ito_fs::{Root, WriteHandle};
use ito_ports::{files::FileStore, store::StoreFailure};
use process::{Launch, Role};
use std::{fs::OpenOptions, os::unix::fs::FileExt};
use worker::{capture, restart};

#[derive(Clone, Copy, Debug)]
enum Mutation {
    None,
    Corrupt,
    Truncate,
}

fn interrupt(format: Format, mutation: Mutation) {
    eprintln!("checkpoint {} {mutation:?}", format.argument());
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
    let first = launch.spawn(Role::Capture);
    first.expect("saved");
    format.check_partial(&directory, FIRST_AVAILABLE);
    assert!(matches!(
        WriteHandle::attach(&path, profile, &manifest),
        Err(StoreFailure::Busy)
    ));
    first.kill();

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
    let second = launch.spawn(Role::Restart);
    second.expect(match mutation {
        Mutation::None => "verified",
        Mutation::Corrupt | Mutation::Truncate => "missing",
    });
    // Until the parent observes that exact verdict, no other piece is
    // available. The replacement cannot accidentally finish a fresh copy.
    seed.publish_remaining();
    second.finish();
    seed.close();

    let totals = database.totals();
    assert_eq!((totals.tasks, totals.executions, totals.claims), (1, 2, 0));
    let host = database.reopen();
    let task = host.snapshot(host.client(1).scope, receipt.task);
    assert!(task.is_released());
    assert_eq!(task.execution().generation.get(), 2);
    host.close();
    format.check_download(&directory);
}

#[test]
fn interrupted_transfers_rehash_saved_pieces_before_resuming() {
    if process::worker() {
        return;
    }
    for format in [Format::V1, Format::V2, Format::Hybrid] {
        interrupt(format, Mutation::None);
    }
    interrupt(Format::V1, Mutation::Truncate);
    interrupt(Format::V2, Mutation::Corrupt);
    interrupt(Format::Hybrid, Mutation::Corrupt);
}
