//! Uncommitted successor reservations must not reuse a previous epoch.
//! A durable Ready execution still owns its exact original registration.

use crate::{ManagedProfile, Metainfo, PrincipalId, ProfileOptions, ShutdownState};
use ito_domain::{Attempt, CreateAttempt};
use ito_fs::create_private_directory;
use std::time::Duration;

#[test]
fn provisional_epochs_advance_independently_of_an_unsent_ready_session() {
    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("private database");
    create_private_directory(&root).expect("private output");
    let mut host =
        ManagedProfile::create(ProfileOptions::new(db.join("tasks.db"), root)).expect("profile");
    let client = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    let input =
        b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:12345678901234567890ee";
    let (info, sources) = Metainfo::extract(input).expect("metainfo");
    let row = client
        .create(client.request().expect("key"), &info, &sources)
        .expect("create");
    let task = client.task(row.task).expect("ready");
    let ready = task.execution().session;
    let shared = &client.shared;
    assert_eq!(shared.registration(&task), Ok(ready));
    let dispatched = task
        .dispatch(CreateAttempt {
            execution: task.execution(),
            number: Attempt::new(1).expect("attempt"),
        })
        .expect("model a dispatched attempt");
    let first = shared.registration(&dispatched).expect("first replacement");
    shared.lock.register(first).expect("reserve");
    shared.lock.retire(first).expect("startup failed");
    let next = shared.registration(&dispatched).expect("replacement retry");
    assert_eq!(next.instance, ready.instance);
    assert!(first.epoch.get() > ready.epoch.get());
    assert!(next.epoch.get() > first.epoch.get());
    assert_eq!(shared.registration(&task), Ok(ready));
    assert!(shared.provisional.lock().expect("reservations").is_empty());
    assert_eq!(
        host.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
