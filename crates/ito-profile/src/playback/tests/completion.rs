//! A seal can spare an idle task a session. Every range still needs a
//! fresh grant and verified bytes after a clean handoff.

mod cancellation;
mod direct;
mod expiry;
#[cfg(unix)]
mod handoff;
mod pressure;
#[cfg(unix)]
mod readback;
mod request;
mod subscription;

use super::*;
use crate::{
    Completion::{self, AllVerified, Incomplete, WantedOnly},
    Desired, ManagedProfile, PrincipalId, ProfileOptions, ShutdownState,
    fixture::{TORRENT, add, eventually, profile},
};
use ito_domain::Creation;
use ito_ports::files::FileStore;
use std::{fs, sync::mpsc::sync_channel};

// Only an offline session accepts a local piece. V1 uses tracked transfer.
const PIECE: usize = 16_384;
const SINGLE: &[u8] = b"d4:infod9:file treed1:ad0:d6:lengthi16384e11:pieces root32:\
    \x1b\xd4\xdb\x45\x0a\xbc\x89\x14\xc2\xfa\xc7\x21\xca\xce\x27\x04\
    \xff\x4c\x16\x02\x8e\x6d\x07\x29\x31\x54\xda\xd2\x89\x83\x56\x94\
    eee12:meta versioni2e4:name1:x12:piece lengthi16384ee12:piece layersdee";

const TIMEOUT: Duration = Duration::from_secs(45);

fn reopen(temp: &tempfile::TempDir) -> (ManagedProfile, ProfileClient) {
    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
    let host = ManagedProfile::open(options).expect("reopen");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    (host, app)
}

fn complete(app: &ProfileClient) -> TaskId {
    let (info, sources) = crate::Metainfo::extract(SINGLE).expect("one v2 piece");
    let request = || app.request().expect("request");
    let row = app.create(request(), &info, &sources).expect("create");
    let id = row.task;
    let file = FileId::new(1).expect("one file");
    app.select(request(), id, row.control_version, &[file])
        .expect("select");
    eventually(|| running(app, id));
    let task = app.task(id).expect("running");
    assert_eq!(task.completion(), Some(Incomplete));
    driver(app, id)
        .submit_piece(&task, 0, vec![b'A'; PIECE])
        .expect("offline piece");
    eventually(|| app.task_view(id).map(|view| view.record.completion()) == Ok(Some(AllVerified)));
    id
}

fn payload(app: &ProfileClient, id: TaskId, temp: &tempfile::TempDir) -> std::path::PathBuf {
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), id).expect("claim");
    fs::read_dir(temp.path().join("output").join(group.name()))
        .expect("group")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("member")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected payload")
}

fn parked(app: &ProfileClient, finished: &[(TaskId, Completion)], active: TaskId) {
    for &(id, result) in finished {
        let task = app.task(id).expect("parked");
        assert_eq!(task.desired(), Desired::Run);
        assert_eq!(task.creation(), Creation::Ready);
        assert_eq!(task.execution().generation.get(), 2);
        assert_eq!(task.last_attempt(), None);
        assert!(task.inherited_selection() && task.writers().is_empty());
        assert_eq!(task.checkpoint_serial(), None);
        assert_eq!(task.completion(), Some(result));
        assert_eq!(app.task_view(id).map(crate::status::obstacle), Ok(None));
    }
    let live = app.shared.playback.0.lock().expect("registrations");
    assert_eq!(live.len(), 1);
    assert!(live.contains_key(&active.get()));
}

#[test]
fn nine_completed_tasks_leave_the_first_slot_to_the_unfinished_download() {
    let (_sessions, temp, host, app) = profile();
    let first = add(&app, 1).task;
    eventually(|| {
        app.task_view(first).map(|view| view.record.completion()) == Ok(Some(WantedOnly))
    });
    let mut finished = vec![(first, WantedOnly)];
    for _ in 1..9 {
        finished.push((complete(&app), AllVerified));
    }
    let last = add(&app, 2).task;
    eventually(|| running(&app, last));
    let store = &*app.shared.store;
    let group = store
        .manifest(store.history(), finished[1].0)
        .expect("sealed file group");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    // Even a probe without a dispatch would observe this missing lease
    // before the coordinator reaches the tenth task.
    let lease = temp
        .path()
        .join("output")
        .join(format!(".ito-lease-{}", group.name()));
    let away = temp.path().join("held");
    fs::rename(&lease, &away).expect("withhold lease while closed");
    let (host, app) = reopen(&temp);
    eventually(|| running(&app, last));
    assert_eq!(
        app.task_view(last).map(|view| view.record.completion()),
        Ok(Some(Incomplete))
    );
    parked(&app, &finished, last);

    let request = || app.request().expect("request");
    let id = finished[1].0;
    let before = app.task(id).expect("complete");
    let paused = app
        .pause(request(), id, before.control_version())
        .expect("pause");
    assert_eq!(
        app.task_view(id).map(|view| view.record.completion()),
        Ok(Some(AllVerified))
    );
    let resumed = app
        .resume(request(), id, paused.control_version)
        .expect("resume");

    // Releasing a later task witnesses another admission scan, without a
    // clock assumption about how quickly the coordinator handles resume.
    let (info, sources) = crate::Metainfo::extract(TORRENT).expect("metainfo");
    let tail = app.create(request(), &info, &sources).expect("later task");
    app.remove(request(), tail.task, tail.control_version)
        .expect("remove");
    eventually(|| app.task(tail.task).expect("tail").is_released());
    parked(&app, &finished, last);
    let after = app.task(id).expect("still parked");
    assert_eq!(after.execution(), before.execution());
    assert_eq!(after.revision(), resumed.revision);
    fs::rename(away, lease).expect("return lease");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_reader_rechecks_a_changed_file_before_it_can_receive_any_bytes() {
    let (_sessions, temp, host, app) = profile();
    let id = complete(&app);
    let file = FileId::new(1).expect("one file");
    let path = payload(&app, id, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(fs::read(&path).expect("original"), [b'A'; PIECE]);
    fs::write(&path, [b'B'; PIECE]).expect("same file and length, different content");

    let (host, app) = reopen(&temp);
    let queued = app.task(id).expect("retired");
    assert_eq!(queued.creation(), Creation::Ready);
    assert_eq!(queued.completion(), Some(AllVerified));
    let (started, wait) = sync_channel(0);
    let (resume, blocked) = sync_channel(0);
    *app.shared.before_selection.lock().expect("gate") = Some(Box::new(move || {
        started.send(()).expect("checking");
        blocked.recv_timeout(TIMEOUT).expect("resume");
    }));
    let reader = app.open_reader(id, file, TIMEOUT).expect("no writer");
    thread::scope(|scope| {
        let pending_read = scope.spawn(|| {
            let mut byte = [0x55];
            (reader.read_at(0, &mut byte, TIMEOUT), byte)
        });
        wait.recv_timeout(TIMEOUT).expect("reader requested repair");
        let pending = app.task(id).expect("rechecking");
        assert!(pending.rechecking() && pending.writers().all_paused());
        assert_eq!(pending.execution(), queued.execution());
        assert_eq!(pending.completion(), None);
        assert_eq!(pending.checkpoint_serial(), None);
        assert!(!pending_read.is_finished());
        request_reader(&app, id, file);
        resume.send(()).expect("continue");
        eventually(|| running(&app, id));
        let checked = app.task(id).expect("new seal");
        assert_eq!(checked.execution(), pending.execution());
        assert_eq!(checked.completion(), Some(Incomplete));
        assert_eq!(
            app.task_view(id).map(|view| view.record.completion()),
            Ok(Some(Incomplete))
        );
        let writer = checked.writers().bindings().next().expect("bound");
        assert_eq!(driver(&app, id).have(writer, 0), Ok(false));
        let sibling = app
            .open_reader(id, file, Duration::from_secs(10))
            .expect("reader after recheck");
        let mut byte = [0x55];
        assert_eq!(
            sibling.read_at(0, &mut byte, Duration::from_millis(100)),
            Ok(ReadStatus::TimedOut)
        );
        assert_eq!(byte, [0x55]);
        sibling.cancel();
        driver(&app, id)
            .submit_piece(&checked, 0, vec![b'A'; PIECE])
            .expect("repair");
        assert_eq!(
            pending_read.join().expect("same call"),
            (Ok(ReadStatus::Ready), *b"A")
        );
    });
    reader.cancel();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn pausing_a_live_picker_drops_the_previous_intents_traffic() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    eventually(|| {
        app.task_view(task)
            .expect("sample")
            .status
            .traffic
            .is_some()
    });
    let before = app.task_view(task).expect("complete");
    assert!(before.status.traffic.is_some());
    let paused = app
        .pause(
            app.request().expect("request"),
            task,
            before.record.control_version,
        )
        .expect("pause");
    eventually(|| app.task_view(task).expect("paused").status.activity == crate::Activity::Idle);
    let after = app.task_view(task).expect("settled");
    assert_eq!(after.record.control_version, paused.control_version);
    assert_eq!(after.status.traffic, None);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn reopening_a_paused_task_preserves_verified_bytes_without_a_session() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let before = app.task_view(task).expect("complete");
    app.pause(
        app.request().expect("pause request"),
        task,
        before.record.control_version,
    )
    .expect("pause");
    eventually(|| app.task_view(task).expect("paused").status.activity == crate::Activity::Idle);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let paused = app.task_view(task).expect("paused task");
    assert!(app.task(task).expect("retired").writers().is_empty());
    assert_eq!(paused.status.traffic, None);
    assert_eq!(
        paused.status.verified,
        Some(crate::VerifiedBytes {
            bytes: PIECE as u64,
            wanted: PIECE as u64
        })
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_unfinished_task_keeps_its_seal_after_reopen_while_waiting_for_a_slot() {
    let (_sessions, temp, host, app) = profile();
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| running(&app, task));
    let paused = app
        .pause(app.request().expect("request"), task, row.control_version)
        .expect("pause");
    eventually(|| app.task_view(task).expect("paused").status.activity == crate::Activity::Idle);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    let (host, app) = reopen(&temp);
    let check = || {
        let view = app.task_view(task).expect("waiting");
        let saved = crate::SelectionProgress::new(Incomplete, 0, 1).expect("missing piece");
        assert_eq!(view.record.progress, Some(saved));
        assert_eq!(view.status.verified, Some(saved.into()));
        assert_eq!(view.status.traffic, None);
        assert!(app.task(task).expect("no writer").writers().is_empty());
    };
    check();
    for _ in 0..crate::SESSIONS.get() {
        let active = add(&app, 2).task;
        eventually(|| running(&app, active));
    }
    app.resume(
        app.request().expect("request"),
        task,
        paused.control_version,
    )
    .expect("resume");
    eventually(|| {
        app.task_view(task).expect("queued").status.activity
            == crate::Activity::Waiting(crate::WaitReason::Capacity)
    });
    check();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
