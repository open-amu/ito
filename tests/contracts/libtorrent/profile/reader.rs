//! A client needs neither a session identity nor a driver turn to read a
//! subscription or wait for a missing piece.

use super::{
    Activity, Desired, ManagedDir, ManagedProfile, Metainfo, ProfileOptions, ShutdownState, client,
    eventually, file, pieces, request, running,
};
use ito_ports::store::StoreFailure;
use ito_profile::{
    Filter, ListUpdate, PrincipalId, ProfileError, ReadStatus, Subscription, TaskView,
};
use std::time::{Duration, Instant};

fn full(stream: &Subscription) -> Vec<TaskView> {
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("start") else {
        panic!("missing initial list");
    };
    rows
}

#[test]
fn a_snapshot_replays_a_later_creation_and_close_invalidates_the_stream() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("create");
    let client = client(&profile);
    let stream = client.subscribe(Filter::All).expect("stream");
    assert!(full(&stream).is_empty());
    assert!(stream.next(Duration::ZERO).expect("empty").is_none());
    let other = profile
        .client(PrincipalId::new(2).expect("other"))
        .expect("grant");
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let accepted = client
        .create(request(&client), &info, &sources)
        .expect("commit");
    let Some(ListUpdate::Changed(created)) = stream.next(Duration::ZERO).expect("creation") else {
        panic!("missing creation");
    };
    let original = client.task_view(accepted.task).expect("created");
    assert_eq!(original.record.sequence, accepted.sequence);
    assert_eq!(original.record.revision, accepted.revision);
    assert_eq!(created.as_slice(), std::slice::from_ref(&original));
    assert_eq!(
        full(&client.subscribe(Filter::All).expect("rebuilt")),
        created
    );
    let hidden = other
        .subscribe(Filter::Task(accepted.task))
        .expect("hidden");
    assert!(full(&hidden).is_empty());
    profile.revoke(other.scope().principal).expect("revoke");
    assert!(matches!(
        other.subscribe(Filter::All),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    ));

    // The next call consumes the creation before delivering the new revision.
    let paused = client
        .pause(request(&client), accepted.task, accepted.control_version)
        .expect("pause");
    let Some(ListUpdate::Changed(changed)) = stream.next(Duration::ZERO).expect("pause") else {
        panic!("missing pause");
    };
    let latest = client.task_view(accepted.task).expect("paused");
    assert_eq!(latest.record.sequence, paused.sequence);
    assert_eq!(latest.record.desired, Desired::Paused);
    assert_eq!(changed, [latest]);
    assert_eq!(
        hidden.next(Duration::ZERO).err(),
        Some(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
    assert!(matches!(
        stream.next(Duration::MAX),
        Err(ProfileError::Closed)
    ));
    assert_eq!(created, [original]);
}

#[test]
fn pausing_ends_only_the_reader_and_the_same_client_can_resume() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("create");
    let client = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let row = client
        .create(request(&client), &info, &sources)
        .expect("commit");
    let selected = client
        .select(request(&client), row.task, row.control_version, &[file(2)])
        .expect("select");
    let task = || client.task_view(row.task).expect("profile remains open");
    eventually(|| running(&task()));
    let reader = client
        .open_reader(row.task, file(2), Duration::from_secs(10))
        .expect("reader");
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
    reader.cancel();
    eventually(|| {
        let view = task();
        view.record.desired == Desired::Paused && view.status.activity == Activity::Idle
    });
    client
        .resume(request(&client), row.task, paused.control_version)
        .expect("resume");
    eventually(|| running(&task()));
    client
        .open_reader(row.task, file(2), Duration::from_secs(10))
        .expect("new reader")
        .cancel();
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn shutdown_with_a_live_client_subscription_and_reader_allows_reopening() {
    let db = ManagedDir::new().expect("private directory");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let client = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = client
        .create(request(&client), &info, &sources)
        .expect("commit");
    let changes = client
        .subscribe(Filter::Task(first.task))
        .expect("subscribe");
    let [mut current]: [TaskView; 1] = full(&changes).try_into().expect("one task");
    assert_eq!(
        current.record,
        client.task_view(first.task).expect("current").record
    );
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
        let task = client.task_view(first.task).expect("snapshot");
        if running(&task) && running(&current) && current.record.revision == task.record.revision {
            assert_eq!(current.record, task.record);
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waiting for confirmed selection"
        );
        let Some(update) = changes.next(Duration::from_secs(1)).expect("poll") else {
            continue;
        };
        let ListUpdate::Changed(rows) = update else {
            panic!("unexpected replacement");
        };
        assert!(!rows.is_empty());
        for row in rows {
            assert_eq!(row.record.task, first.task);
            if row.record.revision == current.record.revision {
                assert_eq!(row.record, current.record);
            } else {
                assert_eq!(row.record.revision.get(), current.record.revision.get() + 1);
                assert!(row.record.sequence > current.record.sequence);
            }
            current = row;
        }
    }
    let first_reader = client
        .open_reader(first.task, file(2), Duration::from_secs(10))
        .expect("reader");
    let second_reader = client
        .open_reader(first.task, file(2), Duration::from_secs(10))
        .expect("second");
    assert!(
        client
            .open_reader(first.task, file(1), Duration::from_secs(10))
            .is_err()
    );
    let mut output = [9; 3];
    assert_eq!(
        first_reader.read_at(0, &mut output, Duration::from_millis(50)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(output, [9; 3]);
    first_reader.cancel();
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
    assert_eq!(client.request(), Err(ProfileError::Closed));
    assert_eq!(
        changes.next(Duration::MAX).err(),
        Some(ProfileError::Closed)
    );
    assert_eq!(
        changes.next(Duration::ZERO).err(),
        Some(ProfileError::Closed)
    );
    assert_eq!(
        second_reader.read_at(0, &mut output, Duration::ZERO),
        Err(ProfileError::Closed)
    );
    assert_eq!(output, [9; 3]);
    let reopened = ManagedProfile::open(options).expect("old handles no longer pin root");
    assert_eq!(reopened.profile_id(), profile.profile_id());
    assert_eq!(
        client.task_view(first.task).err(),
        Some(ProfileError::Closed)
    );
    assert_eq!(
        changes.next(Duration::ZERO).err(),
        Some(ProfileError::Closed)
    );
    assert_eq!(
        second_reader.read_at(0, &mut output, Duration::ZERO),
        Err(ProfileError::Closed)
    );
    assert_eq!(
        reopened.shutdown(Duration::from_secs(10)).expect("close"),
        ShutdownState::Clean
    );
}
