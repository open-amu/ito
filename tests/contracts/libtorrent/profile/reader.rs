//! A client needs neither a session identity nor a driver turn to read a
//! subscription or wait for a missing piece.

use super::{
    ManagedDir, ManagedProfile, Metainfo, ProfileOptions, ShutdownState, client, eventually, file,
    pieces, request,
};
use ito_ports::store::StoreFailure;
use ito_profile::{Filter, PrincipalId, ProfileError, ReadStatus};
use std::{
    num::NonZeroU16,
    time::{Duration, Instant},
};

#[test]
fn a_snapshot_replays_a_later_creation_and_close_invalidates_the_stream() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options).expect("create");
    let client = client(&profile);
    let mut view = client.snapshot(Filter::All).expect("view");
    assert!(view.rows().is_empty());
    let cursor = view.cursor();
    let other = profile
        .client(PrincipalId::new(2).expect("other"))
        .expect("grant");
    assert!(matches!(
        other.subscribe(cursor, NonZeroU16::MIN),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    ));
    let mut stream = client.subscribe(cursor, NonZeroU16::MIN).expect("stream");
    assert!(stream.next_batch(Duration::ZERO).expect("empty").is_none());
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let accepted = client
        .create(request(&client), &info, &sources)
        .expect("commit");
    let batch = stream
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("creation");
    view.apply(batch).expect("apply");
    assert_eq!(view.rows()[0].task, accepted.task);
    assert_eq!(stream.last_applied(), cursor);
    stream.acknowledge(view.cursor()).expect("save");
    assert_eq!(stream.last_applied(), view.cursor());
    assert_eq!(
        client.partition(None).expect("first partition").rows()[0].task,
        accepted.task
    );
    assert_eq!(
        profile.close(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
    assert!(matches!(
        stream.next_batch(Duration::MAX),
        Err(ProfileError::Closed)
    ));
    assert_eq!(stream.last_applied(), view.cursor());
}

#[test]
fn pausing_ends_only_the_reader_and_the_same_client_can_resume() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options).expect("create");
    let client = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let row = client
        .create(request(&client), &info, &sources)
        .expect("commit");
    let selected = client
        .select(request(&client), row.task, row.control_version, &[file(2)])
        .expect("select");
    let task = || client.task(row.task).expect("profile remains open");
    eventually(|| task().checkpoint_serial().is_some() && !task().writers().all_paused());
    let mut reader = client.open_reader(row.task, file(2)).expect("reader");
    let paused = client
        .pause(request(&client), row.task, selected.control_version)
        .expect("pause");
    let mut output = [7; 3];
    eventually(|| match reader.read_at(0, &mut output, Duration::ZERO) {
        Ok(ReadStatus::TimedOut) => false,
        result => {
            assert_eq!(result, Err(ProfileError::ReaderClosed));
            true
        }
    });
    assert_eq!(output, [7; 3]);
    reader.close().expect("lease was released");
    eventually(|| task().writers().all_paused());
    client
        .resume(request(&client), row.task, paused.control_version)
        .expect("resume");
    eventually(|| !task().writers().all_paused());
    client
        .open_reader(row.task, file(2))
        .expect("new reader")
        .close()
        .expect("release");
    assert_eq!(
        profile.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn two_readers_share_a_session_and_close_revokes_the_last_idle_lease() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let client = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = client
        .create(request(&client), &info, &sources)
        .expect("commit");
    let cursor = client
        .snapshot(Filter::Task(first.task))
        .expect("view")
        .cursor();
    let mut changes = client
        .subscribe(cursor, NonZeroU16::MAX)
        .expect("subscribe");
    client
        .select(
            request(&client),
            first.task,
            first.control_version,
            &[file(2)],
        )
        .expect("select");
    let started = Instant::now();
    loop {
        let task = client.task(first.task).expect("snapshot");
        if task.checkpoint_serial().is_some()
            && task
                .writers()
                .bindings()
                .any(|binding| task.writers().binding_paused(binding) == Some(false))
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waiting for confirmed selection"
        );
        if let Some(batch) = changes.next_batch(Duration::from_secs(1)).expect("poll") {
            let cursor = batch.cursor();
            changes.acknowledge(cursor).expect("acknowledge");
        }
    }
    let mut first_reader = client.open_reader(first.task, file(2)).expect("reader");
    let mut second_reader = client.open_reader(first.task, file(2)).expect("second");
    assert!(client.open_reader(first.task, file(1)).is_err());
    let mut output = [9; 3];
    assert_eq!(
        first_reader.read_at(0, &mut output, Duration::from_millis(50)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(output, [9; 3]);
    first_reader.close().expect("close one lease");
    assert_eq!(
        profile.close(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
    assert_eq!(
        second_reader.read_at(0, &mut output, Duration::ZERO),
        Err(ProfileError::Closed)
    );
    assert_eq!(output, [9; 3]);
    let mut reopened =
        ManagedProfile::open(options).expect("old client and reader no longer pin root");
    assert_eq!(
        reopened.close(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
}
