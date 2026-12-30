//! A missing output root during a native payload write must keep the old
//! registration until it can release its pins and hand the claim over.

use super::*;
#[cfg(unix)]
use crate::{Filter, ListUpdate, Projection, Subscription};
use crate::{
    ManagedProfile, Metainfo, PrincipalId, ProfileOptions, ShutdownState,
    fixture::{eventually, profile},
};
use ito_ports::files::FileStore;
#[cfg(unix)]
use std::{fs, time::Instant};

#[cfg(unix)]
mod interruption;
mod recheck;
#[cfg(unix)]
mod selection;

// Two v2 payloads, one leaf each. The second has no cached audit from
// the first. Offline submission goes through the native disk worker.
const PIECE: usize = 16_384;
const METAINFO: &[u8] = b"d4:infod9:file treed1:ad0:d6:lengthi16384e11:pieces root32:\
    \x1b\xd4\xdb\x45\x0a\xbc\x89\x14\xc2\xfa\xc7\x21\xca\xce\x27\x04\
    \xff\x4c\x16\x02\x8e\x6d\x07\x29\x31\x54\xda\xd2\x89\x83\x56\x94\
    ee1:bd0:d6:lengthi16384e11:pieces root32:\
    \xdb\x03\x47\x4b\x1b\x90\x65\x7f\x9f\xe7\x42\xb4\xee\xd7\x75\xe8\
    \xb9\x00\x01\x96\xbf\x26\x2d\x1b\xd8\x52\x1f\x8f\x7f\x3e\xdd\x3f\
    eee12:meta versioni2e4:name1:x12:piece lengthi16384ee12:piece layersdee";

#[cfg(unix)]
fn watch(app: &ProfileClient, held: &ito_domain::Task) -> (Subscription, Projection) {
    let task = held.execution().task;
    let stream = app.subscribe(Filter::Task(task)).expect("watch");
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("baseline") else {
        panic!("missing writer");
    };
    let [view] = rows.as_slice() else {
        panic!("one watched writer");
    };
    assert_eq!(
        view.record,
        Projection::from_task(held, view.record.sequence)
    );
    (stream, view.record.clone())
}

// Status updates can arrive throughout an outage. Only a durable
// change can witness a handoff, and each poll may wait less than requested.
#[cfg(unix)]
fn durable_change(stream: &Subscription, latest: &mut Projection, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        if let Some(update) = stream.next(wait).expect("watch handoff") {
            let ListUpdate::Changed(rows) = update else {
                panic!("no loss of history during the outage");
            };
            assert!(!rows.is_empty());
            let previous = latest.sequence;
            for row in rows {
                assert_eq!(row.record.task, latest.task);
                if row.record.sequence == latest.sequence {
                    assert_eq!(&row.record, latest);
                } else {
                    assert!(row.record.sequence > latest.sequence);
                    assert_eq!(row.record.revision.get(), latest.revision.get() + 1);
                    *latest = row.record;
                }
            }
            if latest.sequence > previous {
                return true;
            }
        }
        if wait.is_zero() {
            return false;
        }
    }
}

#[cfg(unix)]
#[test]
fn a_failed_payload_write_allows_recheck_and_clean_close_after_the_root_returns() {
    write_during_outage(false);
}

#[cfg(unix)]
#[test]
fn close_during_a_failed_payload_write_waits_for_the_root_and_releases_the_registration() {
    write_during_outage(true);
}

#[cfg(unix)]
fn write_during_outage(close_early: bool) {
    let (_sessions, temp, host, app) = profile();
    let (input, sources) = Metainfo::extract(METAINFO).expect("two pieces");
    let request = || app.request().expect("key");
    let row = app.create(request(), &input, &sources).expect("create");
    let task = row.task;
    let first = FileId::new(1).expect("first");
    let second = FileId::new(2).expect("second");
    let key = request();
    let selected = app
        .select(key, task, row.control_version, &[first, second])
        .expect("both");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("running")
            .is_some()
    });
    let original = app.task(task).expect("running");
    let binding = original.writers().bindings().next().expect("bound");
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), task).expect("claimed");
    driver(&app, task)
        .submit_piece(&original, 0, vec![b'A'; PIECE])
        .expect("first");
    eventually(|| {
        let owner = driver(&app, task);
        owner.have(binding, 0) == Ok(true) && owner.pump(binding).expect("settled").idle
    });

    let (changes, mut latest) = watch(&app, &original);
    let root = temp.path().join("output");
    let away = temp.path().join("away");
    fs::rename(&root, &away).expect("move root");
    driver(&app, task)
        .submit_piece(&original, 1, vec![b'B'; PIECE])
        .expect("second");
    eventually(|| {
        app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    if close_early {
        for _ in 0..2 {
            assert_eq!(
                driver(&app, task).pump(binding),
                Err(ito_libtorrent::DriverError::Storage(
                    StoreFailure::Unavailable
                ))
            );
        }
        changes.cancel();
        assert_eq!(
            host.shutdown(Duration::from_millis(250)),
            Ok(ShutdownState::TimedOut)
        );
    } else {
        assert!(!durable_change(
            &changes,
            &mut latest,
            Duration::from_secs(1)
        ));
        changes.cancel();
        assert_eq!(app.task(task).expect("held"), original);
    }
    assert!(!root.exists());
    fs::rename(&away, &root).expect("restore root");
    if !close_early {
        eventually(|| {
            let current = app.task(task).expect("rechecked");
            current.execution() != original.execution()
                && !current.rechecking()
                && current.checkpoint_serial().is_some()
                && app
                    .task_view(task)
                    .map(|view| view.record.completion())
                    .expect("sample")
                    .is_some()
        });
        let current = app.task(task).expect("recovered");
        assert_eq!(current.control_version(), original.control_version());
        assert_eq!(
            current.confirmed_selection(),
            original.confirmed_selection()
        );
        assert!(!current.is_released());
        assert!(group == store.manifest(store.history(), task).expect("same claim"));
    }
    let timeout = Duration::from_secs(10);
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), root))
        .expect("reopen in the same process");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    eventually(|| running(&app, task));
    let reopened = app.task(task).expect("rechecked");
    assert_eq!(
        reopened.completion(),
        Some(ito_domain::Completion::Incomplete)
    );
    assert_eq!(
        reopened.confirmed_selection(),
        original.confirmed_selection()
    );
    assert_eq!(reopened.control_version(), selected.control_version);
    assert_eq!(
        app.select(key, task, row.control_version, &[first, second]),
        Ok(selected)
    );
    let mut bytes = vec![0; PIECE];
    let reader = app
        .open_reader(task, first, Duration::from_secs(10))
        .expect("first");
    assert_eq!(
        reader.read_at(0, &mut bytes, timeout),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, vec![b'A'; PIECE]);
    reader.cancel();
    eventually(|| app.shared.playback.idle(task));
    let missing = app
        .open_reader(task, second, Duration::from_secs(10))
        .expect("second");
    assert_eq!(
        missing.read_at(0, &mut bytes, Duration::from_millis(100)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(bytes, vec![b'A'; PIECE]);
    missing.cancel();
    driver(&app, task)
        .submit_piece(&reopened, 1, vec![b'B'; PIECE])
        .expect("retry on successor");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("sample")
            .is_some_and(|sample| sample.wanted_complete())
    });
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}
