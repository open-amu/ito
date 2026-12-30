//! One pending reader competes with an earlier ordinary download. Use live
//! verified counts, including a smaller picker already serving a reader.

use super::*;
use crate::{
    Activity, Completion, Desired, Metainfo, ShutdownState, VerifiedBytes, WaitReason,
    fixture::{eventually, profile},
};
use ito_domain::Creation;
use ito_ports::files::FileStore;

const PIECE: usize = 16_384;
const TIMEOUT: Duration = Duration::from_secs(10);

// Four independent v2 files. Each holds one full piece of 'A' bytes.
fn queue(app: &ProfileClient) -> TaskId {
    let mut torrent = b"d4:infod9:file treed".to_vec();
    for name in b"abcd" {
        torrent.extend([b'1', b':', *name]);
        torrent.extend(
            b"d0:d6:lengthi16384e11:pieces root32:\
            \x1b\xd4\xdb\x45\x0a\xbc\x89\x14\xc2\xfa\xc7\x21\xca\xce\x27\x04\
            \xff\x4c\x16\x02\x8e\x6d\x07\x29\x31\x54\xda\xd2\x89\x83\x56\x94ee",
        );
    }
    torrent.extend(b"e12:meta versioni2e4:name1:x12:piece lengthi16384ee12:piece layersdee");
    let (info, sources) = Metainfo::extract(&torrent).expect("four files");
    let request = || app.request().expect("request");
    let row = app.create(request(), &info, &sources).expect("create");
    let files = [1, 2, 3, 4].map(|number| FileId::new(number).expect("file"));
    app.select(request(), row.task, row.control_version, &files)
        .expect("all four files");
    row.task
}

fn submit(app: &ProfileClient, task: TaskId, pieces: u32) {
    eventually(|| running(app, task));
    let current = app.task(task).expect("writer");
    let binding = current.writers().bindings().next().expect("bound");
    let owner = driver(app, task);
    for index in 0..pieces {
        owner
            .submit_piece(&current, index, vec![b'A'; PIECE])
            .expect("offline piece");
        eventually(|| {
            owner.have(binding, index) == Ok(true) && owner.pump(binding).expect("settled").idle
        });
    }
}

fn verified(pieces: u32) -> VerifiedBytes {
    VerifiedBytes {
        bytes: u64::from(pieces) * PIECE as u64,
        wanted: 4 * PIECE as u64,
    }
}

fn check_piece(reader: &PlaybackReader) {
    let mut bytes = [0xcc; PIECE];
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, [b'A'; PIECE]);
}

#[test]
fn opening_a_later_download_preempts_only_the_smallest_unwatched_picker() {
    let (_sessions, _temp, host, app) = profile();
    let active = [1, 3, 3, 2, 3, 3, 3, 3].map(|pieces| {
        let task = queue(&app);
        submit(&app, task, pieces);
        (task, pieces)
    });
    let original = active.map(|(task, pieces)| {
        eventually(|| {
            app.task_view(task).expect("sample").status.verified == Some(verified(pieces))
        });
        let current = app.task(task).expect("downloading");
        assert_eq!(current.completion(), Some(Completion::Incomplete));
        (current, Arc::downgrade(&driver(&app, task)))
    });
    let waiting = |task| {
        app.task_view(task).expect("waiting").status.activity
            == Activity::Waiting(WaitReason::Capacity)
    };
    let ordinary = queue(&app);
    eventually(|| waiting(ordinary));
    let queued = app.task(ordinary).expect("first in line");
    let later = queue(&app);
    eventually(|| waiting(later));
    let first = FileId::new(1).expect("first");
    let watching = app
        .open_reader(active[0].0, first, TIMEOUT)
        .expect("watching");
    check_piece(&watching);
    let (before, previous) = &original[3];
    let task = before.execution().task;
    let store = &*app.shared.store;
    let claim = || store.manifest(store.history(), task).expect("group");
    let files = claim();

    let reader = app
        .open_reader(later, first, TIMEOUT)
        .unwrap_or_else(|error| {
            assert_eq!(
                host.shutdown(Duration::from_secs(45)),
                Ok(ShutdownState::Clean)
            );
            panic!("play ahead of the waiting download: {error:?}");
        });
    submit(&app, later, 1);
    check_piece(&reader);
    check_piece(&watching);
    assert_eq!(
        app.shared.playback.0.lock().expect("registrations").len(),
        8
    );
    assert_eq!(app.task(ordinary), Ok(queued.clone()));
    assert!(waiting(ordinary));
    for (current, owner) in &original {
        let other = current.execution().task;
        if other != task {
            assert!(running(&app, other));
            assert_eq!(
                app.task(other).expect("same writer").execution(),
                current.execution()
            );
            assert!(Arc::ptr_eq(
                &owner.upgrade().expect("live"),
                &driver(&app, other)
            ));
        }
    }
    eventually(|| waiting(task));
    assert!(previous.upgrade().is_none());
    let parked = app.task(task).expect("yielded");
    assert_eq!(parked.desired(), Desired::Run);
    assert_eq!(parked.control_version(), before.control_version());
    assert_eq!(parked.creation(), Creation::Ready);
    assert_eq!(
        parked.execution().generation.get(),
        before.execution().generation.get() + 1
    );
    assert!(parked.writers().is_empty() && parked.needs_full_recheck());
    assert_eq!(parked.latest_selection(), before.confirmed_selection());
    assert!(claim() == files);
    assert_eq!(
        app.task_view(task).expect("sealed").status.verified,
        Some(verified(2))
    );

    reader.cancel();
    reader.cancel();
    let mut byte = [9];
    assert_eq!(
        reader.read_at(0, &mut byte, TIMEOUT),
        Err(ProfileError::Cancelled)
    );
    assert_eq!(byte, [9]);
    eventually(|| app.shared.playback.idle(later));
    assert!(running(&app, later));
    let request = || app.request().expect("request");
    app.remove(request(), ordinary, queued.control_version())
        .expect("withdraw ordinary");
    eventually(|| app.task(ordinary).expect("withdrawn").is_released());
    app.pause(
        request(),
        later,
        app.task(later).expect("played").control_version(),
    )
    .expect("free one slot");
    eventually(|| running(&app, task));
    let successor = app.task(task).expect("rechecked");
    assert_eq!(successor.execution(), parked.execution());
    assert_eq!(successor.control_version(), before.control_version());
    assert_eq!(
        successor.confirmed_selection(),
        before.confirmed_selection()
    );
    assert_eq!(
        app.task_view(task).expect("rechecked").status.verified,
        Some(verified(2))
    );
    assert!(claim() == files);
    for number in [1, 2] {
        let file = FileId::new(number).expect("retained");
        check_piece(
            &app.open_reader(task, file, TIMEOUT)
                .expect("read retained file"),
        );
    }
    watching.cancel();
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
    assert!(app.shared.playback.0.lock().expect("joined").is_empty());
}
