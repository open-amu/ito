//! The child blocks with its profile and backend alive. The pipe carries
//! the original receipt identity and never acts as a clean shutdown signal.

use super::*;
use std::{
    io::{self, BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

pub(super) const READY: &str = "ITO_PROFILE_COMMITTED ";

pub(super) fn replay(
    client: &ProfileClient,
    cut: Cut,
    receipt: Receipt,
) -> Result<ControlVersion, ProfileError> {
    let task = receipt.task;
    let expected = Some(receipt.control_version);
    match cut {
        Cut::Created => unreachable!("independent host"),
        Cut::Queued | Cut::QueuedThenRemove | Cut::Selected | Cut::Confirmed | Cut::Sealed => {
            client.select(task, expected, &[file(2)])
        }
        Cut::Pause | Cut::Paused => client.pause(task, expected),
        Cut::Reselected => client.select(task, expected, &[file(1)]),
        Cut::Resume => client.resume(task, expected),
        Cut::Remove => client.remove(task, expected),
    }
}

// The independent host can still lose a reply before choosing files. It
// retains its own window. Replay under a new grant before switching hosts.
fn unselected(host: &ito_contracts::Host, path: &Path, user: ito_contracts::Client) -> Receipt {
    let root = ito_fs::Root::register_downloads(path, host.history.profile).expect("root");
    let (info, _) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let bytes = info
        .metainfo_bytes()
        .clone()
        .with_names(std::sync::Arc::new(info.names().expect("names")));
    let files = ito_runtime::Files::per_task(&*host.store, host.history, &root, &host.scheduler);
    files
        .create_with_metainfo(
            user.create(user.window.request_id().expect("request").get(), 2, 3),
            &ito_contracts::managed::boundary_targets(),
            &bytes,
        )
        .expect("independent admission")
}

pub(super) fn replay_unselected(database: &Path, root: &Path, receipt: Receipt) {
    let (store, lock) = crash::retry_busy(
        || ProcessLock::open(database, None, ito_runtime::SystemClock),
        |error| matches!(error, ito_sqlite::StoreError::Busy),
    )
    .expect("new owner");
    let host = ito_contracts::Host::from_store(store);
    let user = ito_contracts::Client {
        scope: host
            .store
            .authorize(PrincipalId::new(1).expect("principal"))
            .expect("grant"),
        window: receipt.window,
    };
    assert_eq!(unselected(&host, root, user), receipt);
    host.close();
    lock.cancel_startup().expect("return ownership");
}

pub(super) fn commit(database: &Path, root: &Path, cut: Cut) -> ! {
    if cut == Cut::Created {
        let (store, _lock) =
            ProcessLock::create(database, ito_runtime::SystemClock).expect("independent host");
        let host = ito_contracts::Host::from_store(store);
        let user = host.client(1);
        let first = unselected(&host, root, user);
        hold(first, host.snapshot(user.scope, first.task));
    }
    let profile = ManagedProfile::create(ProfileOptions::new(database, root)).expect("create");
    let client = client(&profile);
    let queued = matches!(cut, Cut::Queued | Cut::QueuedThenRemove);
    let options = if queued { only(2).paused() } else { only(2) };
    let created = client.add(host_id(), &torrent(), options).expect("add");
    let task_id = created.task;
    let task = || client.task_view(task_id).expect("snapshot");
    let hold = |receipt, row: Projection| {
        let writer = if row.creation == CreationStage::Ready {
            0
        } else {
            active_execution(database, row.task)
        };
        publish(committed(database, task_id, receipt), writer)
    };
    let selected = created.control_version;
    if queued {
        assert_eq!(task().record.creation, CreationStage::Ready);
        assert!(task().record.latest_selection.is_some());
        assert!(matches!(
            task().record.selection,
            Some(SelectionStatus::Pending(_))
        ));
        hold(selected, task().record);
    }
    if cut == Cut::Selected {
        hold(selected, task().record);
    }
    eventually(|| matches!(task().record.selection, Some(SelectionStatus::Confirmed(_))));
    if cut == Cut::Confirmed {
        hold(selected, task().record);
    }
    eventually(|| running(&task()));
    if cut == Cut::Sealed {
        hold(selected, task().record);
    }
    if cut == Cut::Remove {
        let removed = client.remove(task_id, Some(selected)).expect("remove");
        hold(removed, task().record);
    }
    let paused = client.pause(task_id, Some(selected)).expect("pause");
    if cut == Cut::Pause {
        hold(paused, task().record);
    }
    eventually(|| {
        let view = task();
        view.record.desired == Desired::Paused && view.status.activity == Activity::Idle
    });
    if cut == Cut::Paused {
        hold(paused, task().record);
    }
    if cut == Cut::Reselected {
        assert_eq!(
            profile.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        let successor = reopen(database, root);
        let app = super::client(&successor);
        let ready = app.task_view(task_id).expect("retained").record;
        assert_eq!(ready.creation, CreationStage::Ready);
        assert!(ready.latest_selection.is_some());
        let first = app
            .select(task_id, Some(paused), &[file(3)])
            .expect("replace inherited choice");
        let changed = app
            .select(task_id, Some(first), &[file(1)])
            .expect("replace the still unsent request");
        let queued = app.task_view(task_id).expect("queued").record;
        assert_eq!(queued.creation, CreationStage::Ready);
        assert!(matches!(
            queued.selection,
            Some(SelectionStatus::Pending(_))
        ));
        assert_eq!(
            queued
                .latest_selection
                .expect("replacement")
                .selection_version
                .get(),
            2
        );
        assert_eq!(
            queued.revision,
            committed(database, task_id, changed).revision
        );
        hold(changed, queued);
    }
    assert_eq!(cut, Cut::Resume);
    let resumed = client.resume(task_id, Some(paused)).expect("resume");
    hold(resumed, task().record)
}

pub(super) fn hold(receipt: Receipt, task: Task) -> ! {
    let writer = if task.creation() == Creation::Ready {
        0
    } else {
        task.execution().id.get()
    };
    publish(receipt, writer)
}

pub(super) fn publish(receipt: Receipt, writer: u64) -> ! {
    println!(
        "\n{READY}{} {} {} {} {} {writer}",
        receipt.task.get(),
        receipt.window.serial,
        receipt.request.get(),
        receipt.control_version.get(),
        receipt.sequence
    );
    io::stdout().flush().expect("receipt barrier");
    crash::hold_until_killed()
}

pub(super) fn kill(database: &Path, root: &Path, test: &str, number: usize) -> Barrier {
    let payload = kill_frame(database, root, test, number);
    let mut fields = payload
        .split_ascii_whitespace()
        .map(|value| value.parse::<u64>().expect("field"));
    let barrier = Barrier {
        task: fields.next().and_then(TaskId::new).expect("task"),
        serial: fields.next().and_then(NonZeroU64::new).expect("window"),
        request: fields.next().and_then(RequestId::new).expect("request"),
        control: fields.next().expect("control"),
        sequence: fields.next().expect("sequence"),
        writer: fields.next().expect("writer"),
    };
    assert_eq!(fields.next(), None);
    barrier
}

pub(super) fn kill_frame(database: &Path, root: &Path, test: &str, number: usize) -> String {
    let mut child = Command::new(env::current_exe().expect("same contracts"))
        .args(["--exact", test, "--nocapture"])
        .env(DATABASE, database)
        .env(ROOT, root)
        .env(CASE, number.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent host");
    let pipe = child.stdout.take().expect("receipt pipe");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("barrier");
            #[cfg(windows)]
            assert_ne!(line, crash::NORMAL_EXIT);
            if let Some(payload) = line.strip_prefix(READY) {
                let _ = send.try_send(payload.to_owned());
            }
        }
    });
    let barrier = receive.recv_timeout(Duration::from_secs(40));
    if barrier.is_ok() {
        crash::kill_at_barrier(&mut child);
    } else {
        crash::reap(&mut child);
    }
    reader.join().expect("read through EOF");
    barrier.unwrap_or_else(|error| panic!("{test} case {number} did not commit {error:?}"))
}
