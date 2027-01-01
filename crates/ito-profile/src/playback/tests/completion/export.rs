//! Copying a finished member cannot ask the scheduler to finish a missing
//! one, nor follow a replacement source after bytes have been delivered.

use super::*;
use ito_ports::playback::PlaybackSource;

#[test]
fn an_export_never_queues_a_writer_for_an_unsent_or_unselected_file() {
    let (_temp, app, _) = crate::fixture::unscheduled();
    let task = add(&app, 2).task;
    let original = app.task(task).expect("unsent");
    for number in [1, 2] {
        let file = FileId::new(number).expect("file");
        assert_eq!(
            app.export_reader(task, file).err(),
            Some(ProfileError::ReaderClosed)
        );
    }
    let demand = &app.shared.demand;
    assert!(!demand.reader_pending(&original, demand.now()));
    assert_eq!(app.task(task), Ok(original));
    assert!(!app.shared.playback.has_sessions());
    app.shared.stop();
    app.shared.announcers.join().expect("joined");
}

#[test]
fn only_the_finished_member_of_an_incomplete_writer_can_be_exported() {
    let (_sessions, _temp, host, app) = profile();
    let task = app
        .add(
            crate::fixture::host_id(),
            &super::super::queueing::four_files(),
            crate::AddOptions::default(),
        )
        .expect("four files")
        .task;
    eventually(|| running(&app, task));
    let first = FileId::new(1).expect("first");
    let next = FileId::new(2).expect("next");
    assert_eq!(
        app.export_reader(task, first).err(),
        Some(ProfileError::ReaderClosed)
    );
    let original = app.task(task).expect("writer");
    driver(&app, task)
        .submit_piece(&original, 0, vec![b'A'; PIECE])
        .expect("first piece");
    eventually(|| app.files(task).expect("sample")[0].verified_bytes == Some(PIECE as u64));
    assert_eq!(
        app.task(task).expect("partial").completion(),
        Some(Incomplete)
    );
    assert_eq!(
        app.export_reader(task, next).err(),
        Some(ProfileError::ReaderClosed)
    );
    let (reader, grant) = app.export_reader(task, first).expect("verified member");
    assert_eq!(grant.execution(), original.execution());
    assert!(matches!(grant.source, PlaybackSource::Writer(_)));
    let mut tail = [0xcc; 13];
    assert_eq!(
        reader.read_export(grant, PIECE as u64 - 7, &mut tail),
        Ok(7)
    );
    assert_eq!(&tail[..7], &[b'A'; 7]);
    assert_eq!(&tail[7..], &[0xcc; 6]);
    assert_eq!(reader.read_export(grant, PIECE as u64, &mut tail), Ok(0));
    reader.cancel();
    assert_eq!(
        reader.read_export(grant, 0, &mut tail),
        Err(ProfileError::Cancelled)
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

fn wake(app: &ProfileClient, id: TaskId) -> Arc<PlaybackWake> {
    let sessions = app.shared.playback.0.lock().expect("sessions");
    let WorkerSlot::Active(worker) = &sessions[&id.get()].worker else {
        panic!("missing worker");
    };
    worker.wake.clone()
}

pub(super) fn expire(app: &ProfileClient, id: TaskId) {
    wake(app, id).advance_to(std::time::Instant::now() + Duration::from_secs(30));
}

#[test]
fn a_paused_direct_export_renews_only_with_its_original_authority() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    app.pause(task, None).expect("pause");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let file = FileId::new(1).expect("one file");
    let other = host
        .client(PrincipalId::new(2).expect("other"))
        .expect("client");
    assert_eq!(
        other.export_reader(task, file).err(),
        Some(ProfileError::Missing)
    );
    let (reader, grant) = app.export_reader(task, file).expect("sealed selection");
    assert!(matches!(grant.source, PlaybackSource::Direct(_)));
    let mut bytes = [0xcc; 5];
    assert_eq!(
        reader.read_export(grant, 0, &mut []),
        Err(ProfileError::Storage(StoreFailure::OutOfRange))
    );
    assert_eq!(
        reader.read_export(grant, PIECE as u64 + 1, &mut bytes),
        Err(ProfileError::Storage(StoreFailure::OutOfRange))
    );
    expire(&app, task);
    assert_eq!(reader.read_export(grant, 5, &mut bytes), Ok(5));
    assert_eq!(bytes, [b'A'; 5]);
    assert!(!app.shared.playback.has_sessions());
    let current = app.task(task).expect("sealed");
    let demand = &app.shared.demand;
    assert!(demand.request_reader(&current, demand.now()));
    let sibling = app.export_reader(task, file).expect("second export");
    assert!(demand.reader_pending(&current, demand.now()));
    sibling.0.cancel();
    expire(&app, task);
    app.resume(task, Some(grant.control_version))
        .expect("new intent");
    bytes.fill(0xcc);
    for offset in [0, PIECE as u64] {
        assert_eq!(
            reader.read_export(grant, offset, &mut bytes),
            Err(ProfileError::ReaderClosed)
        );
        assert_eq!(bytes, [0xcc; 5]);
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(
        reader.read_export(grant, 0, &mut bytes),
        Err(ProfileError::Closed)
    );
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn zero_length_still_requires_the_original_file_under_live_and_direct_custody() {
    let (_sessions, temp, host, app) = profile();
    let id = add(&app, 1).task;
    let file = FileId::new(1).expect("empty member");
    eventually(|| {
        running(&app, id) && app.task(id).expect("writer").completion() == Some(WantedOnly)
    });
    let (reader, grant) = app.export_reader(id, file).expect("empty file");
    assert!(matches!(grant.source, PlaybackSource::Writer(_)));
    let mut bytes = [9];
    assert_eq!(reader.read_export(grant, 0, &mut bytes), Ok(0));
    assert_eq!(bytes, [9]);
    let path = app.files(id).expect("names")[0]
        .saved_path
        .clone()
        .expect("original name");
    reader.cancel();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    let (host, app) = reopen(&temp);
    let (reader, grant) = app.export_reader(id, file).expect("empty direct file");
    assert!(matches!(grant.source, PlaybackSource::Direct(_)));
    assert_eq!(reader.read_export(grant, 0, &mut bytes), Ok(0));
    reader.cancel();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    fs::rename(&path, temp.path().join("outside")).expect("move original");
    fs::write(&path, []).expect("another empty file");
    let (host, app) = reopen(&temp);
    assert!(matches!(
        app.export_reader(id, file),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    ));
    assert_eq!(fs::read(path).expect("stranger"), Vec::<u8>::new());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[cfg(unix)]
#[test]
fn even_an_empty_eof_requires_chained_physical_custody() {
    let (_sessions, temp, host, app) = profile();
    let id = add(&app, 1).task;
    eventually(|| app.task(id).expect("writer").completion() == Some(WantedOnly));
    let path = app.files(id).expect("files")[0]
        .saved_path
        .clone()
        .expect("empty member");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let (reader, grant) = app
        .export_reader(id, FileId::new(1).expect("file"))
        .expect("sealed");
    let away = temp.path().join("out");
    fs::rename(&path, &away).expect("move before delivery");
    fs::write(&path, []).expect("unrelated replacement");
    let mut bytes = [9];
    assert_eq!(
        reader.read_export(grant, 0, &mut bytes),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(bytes, [9]);
    fs::remove_file(&path).expect("remove our fixture");
    fs::rename(&away, &path).expect("original");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_late_export_reply_cannot_survive_reauthorization() {
    let (_sessions, _temp, host, app) = profile();
    let host = Arc::new(host);
    let task = complete(&app);
    let file = FileId::new(1).expect("file");
    let (reader, grant) = app.export_reader(task, file).expect("export");
    let wake = wake(&app, task);
    let change = host.clone();
    let caller = app.scope.principal;
    *wake.before_delivery.lock().expect("gate") = Some(Box::new(move || {
        change.revoke(caller).expect("revoke");
        change.client(caller).expect("new grant");
    }));
    let mut bytes = [9];
    for offset in [0, PIECE as u64] {
        assert_eq!(
            reader.read_export(grant, offset, &mut bytes),
            Err(ProfileError::Storage(StoreFailure::Unauthorized))
        );
        assert_eq!(bytes, [9]);
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
