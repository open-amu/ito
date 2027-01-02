//! Crash after committing a policy or granting an external send. A fresh
//! process may only inspect the original send, even without a prior reply.

#[path = "network/inspection.rs"]
mod inspection;
#[path = "network/shares.rs"]
mod shares;

use ito_contracts::{Database, crash};
use ito_domain::{NetworkCapability::OutboundTcp, NetworkConditions, NetworkLimits};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

fn kill_owner(db: &Database, role: &str) -> String {
    let mut fixture = Command::new(env!("CARGO_BIN_EXE_restart_fixture"));
    kill_at(fixture.arg(role).arg(db.path()), "")
}

fn kill_at(command: &mut Command, prefix: &'static str) -> String {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start independent owner");
    let pipe = child.stdout.take().expect("barrier");
    let (send, recv) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut barrier = Some(send);
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("read through EOF");
            #[cfg(windows)]
            assert_ne!(line, crash::NORMAL_EXIT);
            if let Some(message) = line.strip_prefix(prefix)
                && let Some(send) = barrier.take()
            {
                send.send(message.to_owned()).expect("barrier");
            }
        }
    });
    let observed = recv.recv_timeout(Duration::from_secs(30));
    let Ok(message) = observed else {
        crash::reap(&mut child);
        panic!("owner missed the network barrier: {observed:?}");
    };
    crash::kill_at_barrier(&mut child);
    reader.join().expect("join observer");
    message
}

#[test]
fn a_kill_after_commit_preserves_both_the_request_and_the_condition_that_blocks_it() {
    let db = Database::temporary();
    db.create().close();
    assert_eq!(kill_owner(&db, "network"), "2");

    let host = db.reopen_after_kill();
    let worker = host.network();
    let loaded = worker.policy().expect("load after crash");
    let policy = loaded.policy();
    let settings = policy.settings();
    assert_eq!(loaded.history(), host.history);
    assert_eq!(policy.network_version().get(), 2);
    assert_eq!(settings.capabilities(), [OutboundTcp].into());
    assert_eq!(
        settings.limits(),
        NetworkLimits::new(Some(8), Some(65536), Some(8192))
    );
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
