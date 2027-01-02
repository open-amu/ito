//! A blocked drain after removal must not keep a session that never
//! obtained a create grant. Only the coordinator needs to retry the drain.

use super::*;
use crate::{coordinator::Coordinator, fixture};
use ito_domain::Creation;
use ito_ports::{
    files::{FileRoot, FileStore},
    store::StoreFailure,
};

#[test]
fn removing_an_unsent_create_after_registration_returns_the_slot_during_a_busy_drain() {
    let _sessions = fixture::sessions();
    let (_temp, client, _) = fixture::unscheduled();
    let shared = &client.shared;
    let chosen = fixture::add(&client, 2);
    let task = chosen.task;
    let store = &*shared.store;
    let history = store.history();
    let claim = store.manifest(history, task).expect("claim");
    let root = shared.output(task).expect("root").root;
    let guard = root.drain(&claim).expect("bar dispatch and release");
    let mut owner = Coordinator::default();
    let ready = shared.task(task).expect("ready");
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(task)),
        Ok(None)
    );
    // The first report follows registration. No creation can proceed
    // while the exclusive group lock is held.
    fixture::eventually(|| {
        crate::status::reported(shared, &ready)
            == crate::Activity::Blocked(crate::status::NetworkConfirmation)
    });
    assert!(owner.slots.active(task));
    assert_eq!(client.task(task), Ok(ready.clone()));
    let request = crate::fixture::next_window(&client);
    let control_version = client
        .remove(task, Some(chosen.control_version))
        .expect("remove");
    let receipt = crate::fixture::receipt(&client, request).expect("removal");
    assert_eq!(receipt.control_version, control_version);
    let removed = client.task(task).expect("removed");
    assert_eq!(removed.creation(), Creation::Superseded);
    assert_eq!(removed.execution(), ready.execution());
    assert_eq!(removed.revision(), receipt.revision);
    assert_eq!(removed.last_attempt(), None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while owner.slots.active(task) && Instant::now() < deadline {
        owner.slots.reap(shared).expect("reap");
        thread::yield_now();
    }
    let stalled = owner.slots.active(task);
    assert_eq!(client.task(task), Ok(removed.clone()));
    assert!(store.manifest(history, task) == Ok(claim));
    if !stalled {
        assert_eq!(
            owner.admit(shared, shared.delivery_snapshot(task)),
            Ok(None)
        );
        assert_eq!(
            client.task_view(task).map(crate::status::obstacle),
            Ok(Some(crate::status::Files))
        );
        assert_eq!(client.task(task), Ok(removed.clone()));
        assert!(!owner.slots.retrying(
            task,
            removed.control_version(),
            Instant::now() + Duration::from_secs(1),
        ));
    }
    assert_eq!(shared.files(&root).release(task), Ok(false));
    guard.close();
    owner.slots.join(shared).expect("join");
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(task)),
        Ok(None)
    );
    let released = removed.release().expect("release projection");
    assert_eq!(client.task(task), Ok(released));
    assert!(matches!(
        store.manifest(history, task),
        Err(StoreFailure::StalePlan)
    ));
    assert_eq!(client.remove(task, None), Ok(control_version));
    shared.stop();
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut owner.slots).expect("no writer");
    assert!(
        !stalled,
        "unsent create held a session while the file drain was busy"
    );
}
