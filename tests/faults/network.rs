//! Crash between a durable host edit and the next session startup.

use ito_contracts::{Database, crash};
use ito_domain::{NetworkCapability::OutboundTcp, NetworkConditions, NetworkLimits};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

#[test]
fn a_kill_after_commit_preserves_both_the_request_and_the_condition_that_blocks_it() {
    let db = Database::temporary();
    db.create().close();
    let mut child = Command::new(env!("CARGO_BIN_EXE_restart_fixture"))
        .arg("network")
        .arg(db.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start independent owner");
    let pipe = child.stdout.take().expect("barrier");
    let (send, recv) = mpsc::channel();
    let reader = thread::spawn(move || {
        let _ = send.send(BufReader::new(pipe).lines().next());
    });
    let observed = recv.recv_timeout(Duration::from_secs(30));
    if matches!(&observed, Ok(Some(Ok(value))) if value == "2") {
        crash::kill_at_barrier(&mut child);
    } else {
        crash::reap(&mut child);
        panic!("policy did not commit before timeout: {observed:?}");
    }
    reader.join().expect("join observer");

    let host = db.reopen();
    let worker = host.network();
    let loaded = worker.policy().expect("load after crash");
    let policy = loaded.policy();
    let settings = policy.settings();
    assert_eq!(loaded.history(), host.history);
    assert_eq!(policy.network_version().get(), 2);
    assert_eq!(settings.capabilities(), [OutboundTcp].into());
    assert_eq!(settings.limits(), NetworkLimits::new(8, 65536, 8192));
    assert_eq!(
        policy.conditions(),
        NetworkConditions {
            metered: true,
            ..Default::default()
        }
    );
    assert_eq!(
        worker.configure(&loaded, settings, policy.conditions()),
        Ok(loaded.clone())
    );
    let unmetered = worker
        .configure(&loaded, settings, Default::default())
        .expect("new evidence");
    assert_eq!(unmetered.policy().network_version().get(), 3);
    host.close();
}
