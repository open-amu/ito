//! SIGKILL an independent host while its actual disk owner waits inside
//! a mapping change. Reopening must preserve the exact pending action.

use crate::{Scenario, Stage, TIMEOUT, fixture::Trial};
use ito_contracts::{Database, Host, Offline, crash};
use ito_domain::{Binding, SelectionStatus, TaskId};
use ito_fs::Root;
use ito_ports::{
    control::{ActionKind, ControlStore, Pending},
    files::{FileRoot, FileStore},
};
use ito_runtime::WorkerError;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

pub(super) fn child(scenario: Scenario, target: Stage, db: &str, root: &str) -> ! {
    let trial = Trial::open(
        Host::attach(Path::new(db)),
        Path::new(root),
        scenario,
        target,
    );
    trial.start();
    thread::scope(|scope| {
        if scenario.pump {
            let driver = &trial.probe.driver;
            let binding = trial.binding;
            scope.spawn(move || {
                loop {
                    let sample = driver.pump(binding).expect("service selection");
                    assert!(!sample.idle && sample.network_bytes == 0);
                }
            });
        }
        trial.probe.wait();
        let task = trial.task();
        let control = pending(&trial.host, trial.binding);
        println!(
            "held {} {} {}",
            task.execution().task.get(),
            task.revision().get(),
            control
        );
        io::stdout().flush().expect("report held owner");
        io::stdin().read_exact(&mut [0]).expect("parent held pipe");
        panic!("child must not proceed")
    })
}

fn pending(host: &Host, binding: Binding) -> u64 {
    let facts = host
        .store
        .control_snapshot(host.history, binding)
        .expect("projection");
    let Some(Pending::Inspect { action, offset: 0 }) = facts.pending else {
        panic!("missing outstanding grant")
    };
    assert_eq!(action.binding, binding);
    assert_eq!(action.history, host.history);
    let Some(SelectionStatus::Pending(key)) = facts.task.selection() else {
        panic!("replacement must be pending")
    };
    assert_eq!(key.selection_version.get(), 2);
    assert_eq!(action.kind, ActionKind::Select(key));
    assert_eq!(
        facts
            .task
            .confirmed_selection()
            .expect("prior choice")
            .selection_version
            .get(),
        1
    );
    assert_eq!(facts.task.writers().binding_paused(binding), Some(true));
    assert!(!facts.retired && !facts.task.is_released());
    action.id.get()
}

pub(super) fn kill(args: &[String], scenario: Scenario) {
    let database = Database::temporary();
    database.create().close();
    let files = tempfile::tempdir().expect("managed files");
    let mut issuer = Command::new(std::env::current_exe().expect("bench binary"))
        .args(args)
        .arg(database.path())
        .arg(files.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent issuer");
    let pipe = issuer.stdout.take().expect("child output");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut line = String::new();
        if BufReader::new(pipe.take(128)).read_line(&mut line).is_ok() && line.ends_with('\n') {
            let _ = send.send(line);
        }
    });
    let result = receive.recv_timeout(TIMEOUT);
    if result.is_ok() {
        crash::kill_at_barrier(&mut issuer);
    } else {
        crash::reap(&mut issuer);
    }
    reader.join().expect("reader completed");
    let line = result.expect("stage reached");
    let mut fields = line.split_whitespace();
    assert_eq!(fields.next(), Some("held"));
    let mut number = || {
        fields
            .next()
            .expect("field")
            .parse::<u64>()
            .expect("number")
    };
    let task_id = TaskId::new(number()).expect("task");
    let revision = number();
    let expected_control = number();
    assert!(fields.next().is_none());
    let before = database.totals();
    assert_eq!(before.claims, 1);
    let host = database.reopen();
    let task = host.snapshot(host.client(1).scope, task_id);
    assert_eq!(task.revision().get(), revision);
    let binding = task.writers().bindings().next().expect("old writer");
    assert_eq!(pending(&host, binding), expected_control);
    assert_eq!(
        host.controls(&Offline).drive(binding),
        Err(WorkerError::DriverNotBuilt(
            binding.attempt.execution.session
        ))
    );
    let root = Root::register(files.path(), host.history.profile).expect("reopened root");
    let group = host.store.manifest(host.history, task_id).expect("claims");
    // OS custody is gone. It does not prove which priorities were applied.
    let drain = root.drain(&group).expect("dead owner left no pins");
    crate::integrity::verify(&files.path().join(group.name()), scenario);
    drain.close();
    assert_eq!(host.files(&root).release(task_id), Ok(false));
    assert_eq!(pending(&host, binding), expected_control);
    assert_eq!(database.totals(), before);
    root.close();
    host.close();
    println!("recovered");
}
