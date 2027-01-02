//! One finished episode can be watched before its siblings. A late file
//! exposes any assumption that the verified pieces form a prefix.

mod boundary;
mod handoff;
mod restart;
mod switch;

use super::*;
use crate::{Activity, AddOptions, fixture::host_id, playback::tests::queueing::one_piece_files};

const COUNT: u32 = 24;

fn file(number: u32) -> FileId {
    FileId::new(u64::from(number)).expect("episode")
}

fn one_finished(app: &ProfileClient) -> TaskId {
    let torrent = one_piece_files(b"abcdefghijklmnopqrstuvwx");
    let id = app
        .add(host_id(), &torrent, AddOptions::default())
        .expect("select all episodes")
        .task;
    eventually(|| running(app, id));
    let current = app.task(id).expect("writer");
    driver(app, id)
        .submit_piece(&current, COUNT - 1, vec![b'A'; PIECE])
        .expect("last episode");
    eventually(|| {
        let files = app.files(id).expect("progress");
        assert_eq!(files.len(), COUNT as usize);
        files.iter().all(|entry| {
            let length = if entry.file_id == file(COUNT) {
                PIECE as u64
            } else {
                0
            };
            entry.selected && entry.verified_bytes == Some(length)
        })
    });
    assert_eq!(
        app.task(id).expect("partial").completion(),
        Some(Incomplete)
    );
    id
}

fn pause(app: &ProfileClient, id: TaskId) -> ControlVersion {
    let version = app.task(id).expect("writer").control_version();
    let paused = app.pause(id, Some(version)).expect("pause");
    eventually(|| app.task_view(id).expect("settled").status.activity == Activity::Idle);
    paused
}

fn read(reader: &PlaybackReader, offset: i64) {
    let mut bytes = [0xcc; 31];
    assert_eq!(
        reader.read_at(offset, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, [b'A'; 31]);
}

fn refuse_incomplete(app: &ProfileClient, id: TaskId, missing: FileId) {
    let before = app.task(id).expect("intact seal");
    for _ in 0..3 {
        assert_eq!(
            app.open_reader(id, missing, TIMEOUT).err(),
            Some(ProfileError::Storage(StoreFailure::StalePlan))
        );
        assert_eq!(app.task(id), Ok(before.clone()));
        assert!(!matches!(
            app.shared.parking.get(&before),
            crate::coordinator::Report::Waiting(
                crate::coordinator::Parked::Recheck { .. } | crate::coordinator::Parked::Damaged
            )
        ));
    }
}

#[test]
fn a_downloading_selection_serves_the_finished_episode_and_waits_for_a_missing_one() {
    let (_sessions, _temp, host, app) = profile();
    let id = one_finished(&app);
    let original = app.task(id).expect("active");
    let reader = app.open_reader(id, file(COUNT), TIMEOUT).expect("last");
    let missing = app.open_reader(id, file(1), TIMEOUT).expect("first");
    assert!(!app.shared.playback.reading_direct(id));
    thread::scope(|scope| {
        let pending = scope.spawn(|| {
            let mut output = [0xcc];
            (missing.read_at(0, &mut output, TIMEOUT), output)
        });
        eventually(|| app.shared.scheduler.playback_bytes() == Ok(1));
        read(&reader, PIECE as i64 - 31);
        assert!(!pending.is_finished());
        missing.cancel();
        assert_eq!(
            pending.join().expect("waiter"),
            (Err(ProfileError::Cancelled), [0xcc])
        );
    });
    let current = app.task(id).expect("same writer");
    assert_eq!(current.execution(), original.execution());
    assert_eq!(current.control_version(), original.control_version());
    assert!(running(&app, id));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_paused_selection_retires_its_writer_to_play_one_episode_without_resuming() {
    let (_sessions, temp, host, app) = profile();
    let id = one_finished(&app);
    let paused = pause(&app, id);
    // Pause can become visible before the writer's final checkpoint.
    // Establish the stable seal before comparing entire task snapshots.
    eventually(|| {
        app.task(id)
            .expect("paused seal")
            .progress()
            .is_some_and(|saved| saved.verified_bytes() == PIECE as u64)
    });
    let previous = app.task(id).expect("paused writer");
    assert!(!previous.writers().is_empty() && previous.writers().all_paused());
    let previous_driver = Arc::downgrade(&driver(&app, id));
    // An incomplete sibling cannot even trigger retirement.
    refuse_incomplete(&app, id, file(1));
    assert_eq!(app.task(id), Ok(previous.clone()));
    let watch = |app: &ProfileClient| {
        let reader = app.open_reader(id, file(COUNT), TIMEOUT).expect("last");
        assert!(app.shared.playback.reading_direct(id));
        assert!(!app.shared.playback.has_sessions());
        let parked = app.task(id).expect("no writer");
        assert!(parked.writers().is_empty() && parked.last_attempt().is_none());
        assert_eq!(parked.creation(), Creation::Ready);
        assert_eq!(parked.desired(), Desired::Paused);
        assert_eq!(parked.control_version(), paused);
        assert_eq!(parked.completion(), Some(Incomplete));
        assert_eq!(
            app.export_reader(id, file(COUNT)).err(),
            Some(ProfileError::ReaderClosed)
        );
        assert_eq!(
            parked.progress().expect("seal").verified_bytes(),
            PIECE as u64
        );
        refuse_incomplete(app, id, file(1));
        read(&reader, 0);
        assert_eq!(app.task(id), Ok(parked.clone()));
        parked
    };
    let parked = watch(&app);
    assert_ne!(parked.execution(), previous.execution());
    eventually(|| previous_driver.upgrade().is_none());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    assert_eq!(watch(&app), parked);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
