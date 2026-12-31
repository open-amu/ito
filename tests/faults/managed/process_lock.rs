//! The database can close while a backend thread is still running. Only
//! after a verified kill may another host attest that execution's exit.

use super::*;
use ito_contracts::{Host, crash};
use ito_domain::{InstanceEpoch, Task};
use ito_ports::{
    clock::Clock, files::WriteLease, recovery::RecoverySurvey, shutdown::ShutdownStore,
    store::Claim,
};
use ito_sqlite::{ProcessLock, SqliteStore, StoreError};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const DATABASE: &str = "ITO_PROCESS_LOCK_DATABASE";
const CASE: &str = "ITO_PROCESS_LOCK_CASE";
const TEST: &str = "process_lock::a_backend_outlives_database_close_until_the_host_is_killed";
const READY: &str = "ITO_PROCESS_WRITER";

#[path = "process_lock/handoff.rs"]
mod handoff;
#[path = "process_lock/successor.rs"]
mod successor;

struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> u64 {
        1_800_000_000
    }
}

fn owner(path: &Path) {
    let (store, lock) = ProcessLock::open(path, None, Fixed).expect("take process lock");
    let host = Host::from_store(store);
    let client = host.client(1);
    let root = Root::register(&path.with_extension("files"), host.history.profile).expect("root");
    let request = client.create(1, 2, 3);
    let receipt = match host
        .service
        .receipt(client.scope, request.command.id())
        .expect("lookup")
    {
        Some(receipt) => {
            assert!(host.store.previously_clean());
            receipt
        }
        None => host
            .files(&root)
            .create(request, &managed::targets())
            .expect("claim"),
    };
    let ready = host.snapshot(client.scope, receipt.task);
    let execution = ready.execution();
    let manifest = host
        .store
        .manifest(host.history, receipt.task)
        .expect("manifest");
    let lease = WriteLease::acquire(&root, manifest).expect("hold pins");
    let attempt = CreateAttempt {
        execution,
        number: Attempt::new(1).expect("attempt"),
    };
    let plan =
        || ito_engine::plan_dispatch(&ready, attempt, Claim::held_by(&ready), None).expect("grant");
    assert_eq!(
        host.store
            .dispatch_files(host.history, plan(), &lease, None),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(host.snapshot(client.scope, receipt.task), ready);
    lock.register(execution.session)
        .expect("reserve local driver");
    let writer = if env::var(CASE).expect("case") == "uncertain" {
        host.store
            .dispatch_files(host.history, plan(), &lease, None)
            .expect("durable dispatch");
        lease.into_handle().1
    } else {
        drop(lease);
        managed::bind(&host, client, &root, receipt).0
    };
    assert!(lock.after_execution_exit(host.history, execution).is_none());
    if env::var(CASE).expect("case") == "bound" {
        let backup = path.with_extension("backup.db");
        host.store
            .backup(&backup)
            .expect("snapshot with a live writer");
        let (restored, other) = ProcessLock::restore(
            &path.with_extension("restored.db"),
            &backup,
            Some(host.history.profile),
            Fixed,
        )
        .expect("activate independently");
        assert_ne!(restored.history(), host.history);
        assert!(
            other
                .after_execution_exit(restored.history(), execution)
                .is_none()
        );
        assert!(other.survey(restored.history()).is_none());
        restored.close().expect("leave restored task frozen");
    }
    host.close();
    assert!(matches!(lock.close(), Err(StoreError::Busy)));
    drop(lock);
    thread::spawn(move || {
        let _writer = writer;
        println!("\n{READY}");
        io::stdout().flush().expect("writer ready");
        let _ = io::stdin().read_exact(&mut [0]);
        #[cfg(windows)]
        {
            println!("\n{}", crash::NORMAL_EXIT);
            io::stdout().flush().expect("unexpected return");
        }
        panic!("the supervisor must kill the host");
    })
    .join()
    .expect("backend thread");
}

fn kill_owner(path: &Path, case: &str, while_alive: impl FnOnce() -> bool) {
    let mut child = Command::new(env::current_exe().expect("test binary"))
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, path)
        .env(CASE, case)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("child host");
    let pipe = child.stdout.take().expect("barrier pipe");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("read through EOF");
            #[cfg(windows)]
            assert_ne!(line, crash::NORMAL_EXIT);
            if line == READY {
                send.try_send(()).expect("one writer barrier");
            }
        }
    });
    let ready = receive.recv_timeout(Duration::from_secs(30));
    let blocked = if ready.is_ok() {
        let blocked = while_alive();
        crash::kill_at_barrier(&mut child);
        blocked
    } else {
        crash::reap(&mut child);
        false
    };
    reader.join().expect("join observer");
    ready.expect("backend thread remains live");
    assert!(blocked, "a live host lost its process lock at store close");
}

#[test]
fn a_backend_outlives_database_close_until_the_host_is_killed() {
    if let Some(path) = env::var_os(DATABASE) {
        return owner(Path::new(&path));
    }
    for case in [
        "bound",
        "uncertain",
        "deleted",
        "replaced",
        "partial",
        "external",
        "registered",
    ] {
        let db = Database::temporary();
        db.create().close();
        let path = db.path();
        ito_contracts::create_private_directory(&path.with_extension("files"))
            .expect("private root");
        kill_owner(&path, case, || {
            matches!(SqliteStore::open(&path, None, Fixed), Err(StoreError::Busy))
                && matches!(ProcessLock::open(&path, None, Fixed), Err(StoreError::Busy))
        });
        let before = db.totals();
        let sidecar = path.with_extension("db.ito-life");
        match case {
            "deleted" => fs::remove_file(&sidecar).expect("remove the retired file"),
            "replaced" => {
                let old = path.with_extension("retired");
                fs::rename(&sidecar, &old).expect("move the retired file");
                fs::copy(&old, &sidecar).expect("same contents, different identity");
            }
            "partial" => fs::write(&sidecar, [0; 8]).expect("truncate stamp"),
            "external" => db.reopen_after_kill().close(),
            "bound" | "uncertain" | "registered" => {}
            _ => panic!("unexpected case"),
        }
        let (store, lock) = crash::retry_busy(
            || ProcessLock::open(&path, None, Fixed),
            |error| matches!(error, StoreError::Busy),
        )
        .expect("reopen after kill");
        let host = Host::from_store(store);
        let client = host.client(1);
        let receipt = host
            .service
            .receipt(client.scope, client.create(1, 2, 3).command.id())
            .expect("lookup")
            .expect("original receipt");
        let task = host.snapshot(client.scope, receipt.task);
        assert_eq!(
            matches!(task.creation(), Creation::Uncertain(_)),
            case == "uncertain"
        );
        let execution = task.execution();
        if case == "registered" {
            lock.register(execution.session).expect("registered here");
            lock.retire(execution.session)
                .expect("registration returned");
        }
        const SUPPORTED: bool = cfg!(any(
            all(windows, target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(
                target_os = "linux",
                any(target_arch = "aarch64", target_arch = "x86_64")
            )
        ));
        assert_eq!(ProcessLock::is_supported(), SUPPORTED);
        let attested = crash::temp_exit_proof() && matches!(case, "bound" | "uncertain");
        assert_eq!(
            lock.after_execution_exit(host.history, execution).is_some(),
            attested,
            "{case}"
        );
        assert!(lock.survey(host.history).is_none());
        assert!(lock.after_exit(host.history, execution.session).is_none());
        let mut wrong = execution;
        wrong.session.epoch = InstanceEpoch::new(execution.session.epoch.get() + 1).expect("newer");
        assert!(lock.after_execution_exit(host.history, wrong).is_none());
        assert_eq!(before.claims, 1);
        assert_eq!(db.totals().claims, 1);
        let root = crash::register_after_kill(&path.with_extension("files"), host.history.profile);
        host.service
            .submit(client.remove(2, receipt.task, task.control_version()))
            .expect("remove");
        let removed = host.snapshot(client.scope, receipt.task);
        successor::release(&db, &host, &root, &lock, &removed, client, attested);
        assert_eq!(db.totals().claims, 0);
        assert_eq!(
            host.store
                .finish_shutdown(host.history, Duration::from_secs(10)),
            Ok(true)
        );
        lock.close().expect("retired all local sessions");
        let reopened = db.reopen();
        let client = reopened.client(1);
        assert!(reopened.snapshot(client.scope, receipt.task).is_released());
        reopened.close();
    }
}
