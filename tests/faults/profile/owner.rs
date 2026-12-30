//! The child blocks with its profile and backend alive. The pipe carries
//! the original receipt identity and never acts as a clean shutdown signal.

use super::*;
use std::{
    io::{self, BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const READY: &str = "ITO_PROFILE_COMMITTED ";

pub(super) fn replay(
    client: &ProfileClient,
    cut: Cut,
    receipt: Receipt,
) -> Result<Receipt, ProfileError> {
    let key = ProfileRequest::from_window(receipt.window).expect("original window");
    let task = receipt.task;
    let prior =
        || ito_domain::ControlVersion::new(receipt.control_version.get() - 1).expect("predecessor");
    match cut {
        Cut::Created => {
            let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
            client.create(key, &info, &sources)
        }
        Cut::Queued | Cut::QueuedThenRemove | Cut::Selected | Cut::Confirmed | Cut::Sealed => {
            client.select(key, task, prior(), &[file(2)])
        }
        Cut::Pause | Cut::Paused => client.pause(key, task, prior()),
        Cut::Reselected => client.select(key, task, prior(), &[file(1)]),
        Cut::Resume => client.resume(key, task, prior()),
        Cut::Remove => client.remove(key, task, prior()),
    }
}

pub(super) fn commit(database: &Path, root: &Path, cut: Cut) -> ! {
    let profile = ManagedProfile::create(ProfileOptions::new(database, root)).expect("create");
    let client = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let created = client
        .create(request(&client), &info, &sources)
        .expect("create task");
    let task_id = created.task;
    let task = || client.task_view(task_id).expect("snapshot");
    let hold = |receipt, row: Projection| {
        let writer = if row.creation == CreationStage::Ready {
            0
        } else {
            active_execution(database, row.task)
        };
        publish(receipt, writer)
    };
    if cut == Cut::Created {
        hold(created, task().record);
    }
    // Pausing before the first choice makes a pending selection deterministic.
    let queued = matches!(cut, Cut::Queued | Cut::QueuedThenRemove);
    let prior = if queued {
        client
            .pause(request(&client), task_id, created.control_version)
            .expect("pause before dispatch")
    } else {
        created
    };
    let selected = client
        .select(request(&client), task_id, prior.control_version, &[file(2)])
        .expect("select");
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
        let removed = client
            .remove(request(&client), task_id, selected.control_version)
            .expect("remove");
        hold(removed, task().record);
    }
    let paused = client
        .pause(request(&client), task_id, selected.control_version)
        .expect("pause");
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
            .select(request(&app), task_id, paused.control_version, &[file(3)])
            .expect("replace inherited choice");
        let changed = app
            .select(request(&app), task_id, first.control_version, &[file(1)])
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
        assert_eq!(queued.revision, changed.revision);
        hold(changed, queued);
    }
    assert_eq!(cut, Cut::Resume);
    let resumed = client
        .resume(request(&client), task_id, paused.control_version)
        .expect("resume");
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
        "\n{READY}{} {} {} {} {writer}",
        receipt.task.get(),
        receipt.window.serial,
        receipt.control_version.get(),
        receipt.sequence
    );
    io::stdout().flush().expect("receipt barrier");
    crash::hold_until_killed()
}

pub(super) fn kill(database: &Path, root: &Path, test: &str, number: usize) -> Barrier {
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
                let mut fields = payload
                    .split_ascii_whitespace()
                    .map(|value| value.parse::<u64>().expect("field"));
                let barrier = Barrier {
                    task: fields.next().and_then(TaskId::new).expect("task"),
                    serial: fields.next().and_then(NonZeroU64::new).expect("window"),
                    control: fields.next().expect("control"),
                    sequence: fields.next().expect("sequence"),
                    writer: fields.next().expect("writer"),
                };
                assert_eq!(fields.next(), None);
                let _ = send.try_send(barrier);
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
