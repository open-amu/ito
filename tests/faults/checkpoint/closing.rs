//! A read lease blocks release even after stop. A physical pin blocks the
//! clean marker even after the managed writer publishes its final capture.

#[path = "closing/lease.rs"]
mod lease;
#[path = "closing/replay.rs"]
mod replay;

use super::{
    super::{Format, Network, Peers, session::start},
    Launch, Role, barrier,
};
use crate::{
    DriverError, Trial, poll, targets,
    transfer::{middle, wait_for_pieces},
};
use ito_contracts::{Client, Database, Host};
use ito_fs::Root;
use ito_ports::{
    acceptance::{Authorization, PrincipalId, Scope, WindowId},
    checkpoint::CheckpointStore,
    control::ControlStore,
    files::{FileKind, FileRoot, FileStore, PayloadRoot},
    shutdown::{ShutdownDriver, StoppedWriter},
    store::StoreFailure,
};
use ito_runtime::shutdown::ShutdownState;
use std::time::Duration;

// The supervisor holds a cursor from this request window. Minting a new
// client in either process would revoke the subscription under test.
pub(super) fn client(host: &Host) -> Client {
    let number = |key| {
        std::env::var(key)
            .expect("argument")
            .parse::<u64>()
            .expect("number")
    };
    Client {
        scope: Scope {
            profile: host.history.profile,
            epoch: host.history.epoch,
            principal: PrincipalId::new(1).expect("principal"),
            authorization: Authorization::new(number("ITO_CLOSING_GRANT")).expect("grant"),
        },
        window: WindowId {
            history: host.history,
            serial: std::num::NonZeroU64::new(number("ITO_CLOSING_WINDOW")).expect("window"),
        },
    }
}

#[test]
fn a_killed_host_cannot_retain_a_reader_or_commit_queued_commands() {
    exercise(false);
}

#[test]
fn a_final_capture_survives_a_kill_before_the_clean_watermark() {
    exercise(true);
}

fn exercise(drained: bool) {
    let (mut peers, magnet) = Peers::launch(Format::V1, Network::Direct);
    let db = Database::temporary();
    let host = db.create();
    let profile = host.history.profile;
    let client = host.client(1);
    let workspace = ito_contracts::ManagedDir::new().expect("private root");
    let path = workspace.path().canonicalize().expect("root");
    let root = Root::register(&path, profile).expect("register");
    let mut group = targets();
    // Ordinary grants read base payloads. A selection instead requires
    // an auxiliary-only base, so the two interruption points are distinct.
    if !drained {
        group[1].kind = FileKind::Payload;
    }
    let expired = replay::view(&host, client.scope).cursor();
    let task = host
        .files(&root)
        .create(client.create(1, 2, 3), &group)
        .expect("claim")
        .task;
    let view = replay::view(&host, client.scope);
    let manifest = host.store.manifest(host.history, task).expect("group");
    root.close();
    host.close();
    let launch = Launch {
        database: &db.path(),
        directory: &path,
        task,
        source: peers.source(),
        drained,
        magnet: &magnet,
        format: Format::V1,
    };
    let mut first = launch.spawn_with(Role::Closing, |cmd| {
        cmd.env(
            "ITO_CLOSING_GRANT",
            client.scope.authorization.get().to_string(),
        )
        .env("ITO_CLOSING_WINDOW", client.window.serial.to_string());
    });
    let ack = (!drained).then(|| {
        first.expect("acknowledged");
        let position = replay::watermark(&db);
        first.proceed();
        position
    });
    first.expect(if drained { "flushed" } else { "sealed" });
    let before = db.totals();
    assert_eq!((before.tasks, before.executions, before.claims), (1, 1, 1));
    first.kill(&path, profile, &manifest);
    assert_eq!(db.totals(), before);
    let clean: bool = db
        .reader()
        .query_row("SELECT clean FROM shutdown_marker", [], |row| row.get(0))
        .expect("shutdown marker");
    assert!(!clean);
    if let Some(position) = ack {
        assert_eq!((before.operations, before.receipts), (3, 3));
        replay::resume(&db, &path, client, expired, view, position);
    } else {
        let directory = path.join(manifest.name());
        launch
            .format
            .check_partial_group(&directory, launch.source.initial());
        let next = launch.spawn(Role::Restart);
        next.expect("verified");
        peers.publish_remaining();
        next.finish();
        launch.format.check_download(&directory);
        assert_eq!(db.totals().executions, 2);
    }
    peers.close();
    assert_eq!(db.totals().claims, 0);
}

pub(super) fn capture(launch: &Launch<'_>) {
    let (trial, pending) = start(launch, Role::Closing);
    assert_eq!(pending, None);
    let choice = middle(&trial, launch.format);
    if !launch.drained {
        lease::interrupt(&trial);
    }
    let task = trial.select(choice);
    let binding = trial.binding;
    trial.driver.start_transfer(&task).expect("allow transfer");
    let observed = wait_for_pieces(&trial, launch.source.initial());
    assert_eq!(observed.network_bytes, launch.source.bytes());
    let host = &trial.host;
    let history = host.history;
    let (_, group, payloads) = host.store.group(history, &task).expect("selection");
    let pin = trial
        .root
        .pin_payloads(&group, &payloads)
        .expect("separate pin");
    let mut close = host
        .managed_shutdown(&trial.driver, &trial.root, &[binding])
        .expect("writer");
    poll("final writer retirement", || {
        let state = close.close(Duration::from_secs(1)).expect("shutdown");
        assert_ne!(state, ShutdownState::Clean);
        (state == ShutdownState::Pending && trial.driver.pump(binding) == Err(DriverError::Closed))
            .then_some(())
    });
    assert_eq!(
        trial.driver.close_writer(history, binding),
        Ok(StoppedWriter { history, binding })
    );
    let sealed = host
        .store
        .control_snapshot(history, binding)
        .expect("binding")
        .task;
    assert_eq!(sealed.control_version(), task.control_version());
    assert_eq!(sealed.revision().get(), task.revision().get() + 1);
    let saved = host
        .store
        .checkpoint(history, &sealed)
        .expect("flush")
        .expect("capture");
    assert_eq!(saved.serial().get(), 1);
    assert_eq!(saved.stats().downloaded_bytes(), observed.network_bytes);
    assert!(saved.stats().is_complete());
    assert!(matches!(trial.root.drain(&group), Err(StoreFailure::Busy)));
    barrier("flushed");
    drop(pin);
    panic!("host survived the final flush");
}
