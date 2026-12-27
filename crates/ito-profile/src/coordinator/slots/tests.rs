//! A retry deadline applies only to one intent. Yield requests describe
//! the current shortage and must be withdrawn as soon as it disappears.

use super::*;
use ito_domain::ControlVersion;

#[test]
fn a_deferred_task_does_not_consume_capacity_and_a_new_intent_skips_the_delay() {
    let mut slots = Slots::default();
    let task_id = TaskId::new(1).expect("task");
    let first = ControlVersion::INITIAL;
    let second = ControlVersion::new(first.get() + 1).expect("intent");
    let now = Instant::now();
    slots.retry.insert(task_id.get(), (first, now));
    assert!(slots.retrying(task_id, first, now));
    assert!(!slots.full());
    assert!(!slots.retrying(task_id, second, now));
    assert!(slots.retry.is_empty());
    slots.retry.insert(task_id.get(), (second, now));
    assert!(!slots.retrying(task_id, second, now + Duration::from_secs(1)));
    assert!(slots.retry.is_empty());
    assert_eq!(TaskBlocker::Retry.action(), crate::TaskAction::Wait);
    let pending = ProfileError::Driver(ito_libtorrent::DriverError::Pending);
    assert_eq!(
        TaskBlocker::after_failure(ito_domain::Desired::Run, pending),
        TaskBlocker::Retry
    );
}

#[test]
fn only_idle_sessions_needed_now_get_a_yield_request() {
    let mut slots = Slots::default();
    let [first, second, third] = [1, 2, 3].map(|key| {
        let signal = Arc::new(Signal {
            yield_slot: AtomicBool::new(false),
            heartbeat: Mutex::new(Instant::now()),
        });
        let slot = Slot {
            task_id: TaskId::new(key).expect("task"),
            signal: signal.clone(),
            worker: thread::spawn(|| Ok(())),
        };
        slots.active.insert(key, slot);
        signal
    });
    let marked =
        || [&first, &second, &third].map(|signal| signal.yield_slot.load(Ordering::Acquire));
    slots.request_capacity(1, |task| task.get() != 1);
    assert_eq!(marked(), [false, true, false]);
    slots.request_capacity(2, |task| task.get() != 2);
    assert_eq!(marked(), [true, false, true]);
    slots.request_capacity(0, |_| true);
    assert_eq!(marked(), [false; 3]);
    for slot in slots.active.into_values() {
        assert_eq!(slot.worker.join().expect("join"), Ok(()));
    }
}

#[test]
fn a_panicked_session_remains_blocked_when_the_user_changes_intent() {
    use crate::{Metainfo, PrincipalId, ProfileClient, ProfileOptions, announce::Announcers};
    use ito_fs::{Root, create_private_directory};
    use ito_runtime::SystemClock;
    use ito_sqlite::ProcessLock;

    // Keep scheduling under test control so another worker cannot produce a report.
    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("database");
    create_private_directory(&root).expect("output");
    let database = db.join("tasks.db");
    let (store, lock) = ProcessLock::create(&database, SystemClock).expect("store");
    let scope = store
        .authorize(PrincipalId::new(1).expect("principal"))
        .expect("grant");
    let output = Root::register(&root, store.history().profile).expect("register");
    let shared = Arc::new(Shared::new(
        store,
        lock,
        output,
        ProfileOptions::new(database, root),
        ito_tracker::Client::new(Duration::from_secs(1)).expect("tracker"),
        Announcers::new().expect("announcers"),
    ));
    let client = ProfileClient {
        shared: shared.clone(),
        scope,
    };
    let input =
        b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    let (info, sources) = Metainfo::extract(input).expect("metainfo");
    let row = client
        .create(client.request().expect("key"), &info, &sources)
        .expect("create");
    let task_id = row.task;
    let mut slots = Slots::default();
    let slot = Slot {
        task_id,
        signal: Arc::new(Signal {
            yield_slot: AtomicBool::new(false),
            heartbeat: Mutex::new(Instant::now()),
        }),
        worker: thread::spawn(|| panic!("lost session")),
    };
    slots.finish(slot, &shared).expect("quarantine");
    assert_eq!(client.blocker(task_id), Ok(Some(TaskBlocker::Worker)));
    client
        .remove(client.request().expect("key"), task_id, row.control_version)
        .expect("remove");
    let reason = client.blocker(task_id);
    assert!(slots.active(task_id));
    assert_eq!(slots.join(&shared), Err(ProfileError::Thread));
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
    assert_eq!(reason, Ok(Some(TaskBlocker::Worker)));
}
