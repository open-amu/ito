//! Kill a real offline writer with its base and selected files still pinned.
//! Only a fresh registration and verification may expose retained bytes.

#[path = "offline/creation.rs"]
mod creation;
#[path = "offline/exit.rs"]
mod exit;
#[path = "offline/gate.rs"]
mod gate;
#[path = "offline/inheritance.rs"]
mod inheritance;
#[path = "offline/interruption.rs"]
mod interruption;
#[path = "offline/pending.rs"]
mod pending;
#[path = "offline/removal.rs"]
mod removal;
#[path = "offline/writer.rs"]
mod writer;

use super::*;
use ito_contracts::{crash, sources::Vault};
use ito_domain::{InstanceEpoch, Session};
use ito_libtorrent::sources::Metainfo;
use ito_ports::{checkpoint::CheckpointStore, sources::SourceStore};
use std::{
    env,
    io::{self, BufRead, BufReader, Write},
    num::NonZeroU64,
    path::Path,
    process::{Command as Process, Stdio},
    sync::mpsc,
    thread,
};

const TEST: &str =
    "checkpoint::offline::a_killed_offline_writer_requires_fresh_selection_and_hashes";
const DATABASE: &str = "ITO_OFFLINE_DB";
const ROOT: &str = "ITO_OFFLINE_ROOT";
const TASK: &str = "ITO_OFFLINE_TASK";
const CASE: &str = "ITO_OFFLINE_CASE";

fn sample(case: &str) -> (Vec<u8>, FileId, Vec<u8>) {
    match case {
        "change" | "legacy" | "unanswered" | "removing" | "paging" => {
            (pieces::metadata(), file(2), pieces::first())
        }
        "v2" | "hybrid" => {
            let layout = if case == "v2" {
                formats::Format::V2
            } else {
                formats::Format::Hybrid
            };
            (formats::metadata(layout), file(1), formats::first_piece())
        }
        _ => panic!("unknown fixture"),
    }
}

fn extract(case: &str) -> (Metainfo, ito_ports::sources::SourceList) {
    let (clean, _, _) = sample(case);
    let (info, list) = Metainfo::extract(&sources::enrich(&clean)).expect("separate sources");
    assert_eq!(list.entries().len(), 4);
    assert_eq!(info.metainfo_bytes().bytes(), clean);
    (info, list)
}

fn barrier(id: u64) -> ! {
    println!("\nHELD {id}");
    io::stdout().flush().expect("publish");
    crash::hold_until_killed()
}

fn interrupt<T>(
    case: &str,
    db: &Database,
    dir: &Path,
    task: TaskId,
    deliver: impl FnOnce(NonZeroU64) -> T,
) -> T {
    supervise(case, db, dir, task, deliver).0
}

fn supervise<T>(
    case: &str,
    db: &Database,
    dir: &Path,
    task: TaskId,
    deliver: impl FnOnce(NonZeroU64) -> T,
) -> (T, Option<String>) {
    let mut child = Process::new(env::current_exe().expect("test binary"))
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, db.path())
        .env(ROOT, dir)
        .env(TASK, task.get().to_string())
        .env(CASE, case)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent writer");
    let pipe = child.stdout.take().expect("reply");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut owner = None;
        let mut lines = BufReader::new(pipe).lines();
        for line in lines.by_ref() {
            let line = line.expect("read writer barrier");
            if line.starts_with("owner ") {
                owner = Some(line);
                continue;
            }
            if let Some(id) = line.strip_prefix("HELD ").and_then(|id| id.parse().ok()) {
                let _ = send.send((id, owner));
                break;
            }
        }
        #[cfg(windows)]
        crash::reject_normal_exit(lines);
    });
    let held = receive
        .recv_timeout(Duration::from_secs(60))
        .map(|(number, owner)| (deliver(number), owner));
    if held.is_ok() {
        crash::kill_at_barrier(&mut child);
    } else {
        crash::reap(&mut child);
    }
    reader.join().expect("observer");
    held.expect("durable checkpoint or selection")
}

fn recover(case: &str, lose_successor: bool) {
    let db = Database::temporary();
    let dir = ManagedDir::new().expect("root");
    let host = db.create();
    let client = host.client(1);
    let root = Root::register(dir.path(), host.history.profile).expect("register");
    let vault = Vault::default();
    let (info, list) = extract(case);
    let task = host
        .files(&root)
        .sources(&vault)
        .create_with_metainfo(
            client.create(1, 2, 3),
            &targets(),
            &list,
            info.metainfo_bytes(),
        )
        .expect("create")
        .task;
    root.close();
    host.close();
    let serial = interrupt(case, &db, dir.path(), task, |id| id);

    // Reuse the retained bytes. Lose the replacement while it is still
    // applying the expanded choice from the first writer's sealed record.
    let inherited = lose_successor.then(|| interrupt("inherit", &db, dir.path(), task, |id| id));
    let held = db.totals();
    let executions = if inherited.is_some() { 2 } else { 1 };
    assert_eq!(
        (held.tasks, held.executions, held.claims),
        (1, executions, 1)
    );
    let host = db.reopen_after_kill();
    let client = host.client(1);
    let root = crash::register_after_kill(dir.path(), host.history.profile);
    #[cfg(windows)]
    crash::drain_after_kill(
        &root,
        &host.store.manifest(host.history, task).expect("group"),
    );
    let paused = host.snapshot(client.scope, task);
    let binding = paused.writers().bindings().next().expect("old writer");
    assert_eq!(paused.writers().binding_paused(binding), Some(true));
    let prior = if let Some(action) = inherited {
        assert_eq!(inheritance::pending(&host, &paused, binding), action);
        host.store
            .candidates(host.history, &paused)
            .expect("original checkpoint")
    } else {
        host.store
            .checkpoint(host.history, &paused)
            .expect("snapshot")
            .expect("sealed")
    };
    assert_eq!(prior.binding().attempt.execution.generation.get(), 1);
    assert_eq!(prior.serial().get(), serial.get());
    let prior_choice = prior.selection();
    let saved = host
        .files(&root)
        .load_metainfo(client.scope, task)
        .expect("owner")
        .expect("original envelope");
    assert_eq!(&saved, info.metainfo_bytes());
    let sealed = host
        .store
        .load_sources(client.scope, task)
        .expect("read")
        .expect("original credentials");
    vault.verify(&sealed, &list);
    let manifest = prior_choice.manifest().clone();
    let choice = Selection::new(&manifest, manifest.manifest_id(), prior_choice.files())
        .expect("new execution");
    assert_eq!(
        prior_choice.selection_version().get(),
        if case == "change" { 2 } else { 1 }
    );
    if case == "change" {
        assert_eq!(choice.files(), [file(1), file(2)]);
    } else {
        assert_eq!(choice.files(), [sample(case).1]);
    }
    assert_eq!(prior.verified(), [true, false]);
    assert_eq!(db.totals(), held);
    let (session, driver) =
        inheritance::successor(&host, &paused, manifest.manifest_id(), saved.bytes());
    assert_eq!(prior.format() != driver.format(), case == "legacy");
    let trial = Trial {
        driver,
        binding,
        manifest,
        host,
        client,
        root,
        dir,
        db,
    };
    let (trial, fresh) = compatibility::handoff(trial, &choice, session);
    assert_eq!(
        fresh.binding().attempt.execution.generation.get(),
        executions + 1
    );
    assert_eq!(trial.driver.pump(binding), Err(DriverError::Unauthorized));
    if inherited.is_some() {
        assert_eq!(
            trial.driver.pump(prior.binding()),
            Err(DriverError::Unauthorized)
        );
    }
    let stale = PieceRequest {
        file: sample(case).1,
        binding,
        selection: Selection::new(
            &trial.manifest,
            trial.manifest.manifest_id(),
            &[sample(case).1],
        )
        .expect("first selection")
        .key(),
        range: None,
        read_id: ReadId::new(1).expect("first request"),
        index: 0,
    };
    let expected = if case == "legacy" {
        [false, true]
    } else {
        [true, false]
    };
    assert_eq!(fresh.verified(), expected);
    for (index, held) in expected.into_iter().enumerate() {
        assert_eq!(trial.driver.have(trial.binding, index as u32), Ok(held));
    }
    assert_eq!(read(&trial, &choice), Err(StoreFailure::StalePlan));
    resume(&trial, 9);
    assert_eq!(
        trial.driver.poll_piece(stale),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        trial.driver.request_piece(stale, 0),
        Err(StoreFailure::Unauthorized)
    );
    if case == "legacy" {
        trial
            .driver
            .submit_piece(&trial.snapshot(), 0, pieces::first())
            .expect("repair");
        assert_eq!(trial.settle().piece, PieceState::Idle);
        assert_eq!(trial.driver.have(trial.binding, 1), Ok(true));
    }
    assert_eq!(read(&trial, &choice), Ok(sample(case).2));
    let remove = trial
        .client
        .remove(10, task, trial.snapshot().control_version());
    trial.host.service.submit(remove).expect("remove");
    assert_eq!(trial.host.files(&trial.root).release(task), Ok(false));
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(trial.host.files(&trial.root).release(task), Ok(true));
    let totals = trial.db.totals();
    assert_eq!(
        (totals.tasks, totals.executions, totals.claims),
        (1, executions + 1, 0)
    );
    trial.driver.close().expect("join");
}

#[test]
fn a_killed_offline_writer_requires_fresh_selection_and_hashes() {
    if let Some(db) = env::var_os(DATABASE) {
        let path = PathBuf::from(env::var_os(ROOT).expect("root"));
        let task =
            TaskId::new(env::var(TASK).expect("task").parse().expect("number")).expect("task");
        let case = env::var(CASE).expect("case");
        let host = if matches!(case.as_str(), "restart" | "inherit") {
            Host::attach_after_kill(Path::new(&db))
        } else {
            Host::attach(Path::new(&db))
        };
        if matches!(case.as_str(), "create" | "restart") {
            creation::hold(&host, &path, task, &case);
        }
        if case == "pending" {
            pending::issue(&host, &path, task);
        }
        if case == "inherit" {
            inheritance::hold(&host, &path, task);
        }
        writer::save(host, &path, task, &case);
    }
    for case in ["change", "v2", "hybrid", "legacy"] {
        recover(case, false);
    }
    recover("change", true);
}
