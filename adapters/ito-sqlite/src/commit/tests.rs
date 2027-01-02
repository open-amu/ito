//! Real, isolated profiles with controllable admission and completion boundaries.

mod authority;
mod completion;
mod queue;
mod sources;

use std::num::NonZeroU32;

use ito_domain::{Download, InstanceEpoch, InstanceId, OutputId, Session, SourceId};
use ito_ports::{
    acceptance::{Assignment, Command, Create, PrincipalId},
    store::{ProfileId, StoreEpoch},
};
use rusqlite::{ErrorCode, Transaction};

use super::*;
use crate::{OpenMode, StoreError, open, writer};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        100
    }
}

fn example() -> (crate::fixture::TempDir, OpenMode, Request, CommitPlan) {
    let directory = crate::fixture::tempdir().expect("temporary profile");
    let path = directory.path().join("profile.db");
    let (mode, request, plan) = reserve_at(&path);
    (directory, mode, request, plan)
}

fn reserve_at(path: &std::path::Path) -> (OpenMode, Request, CommitPlan) {
    let profile = ProfileId::new(1).expect("profile");
    let epoch = StoreEpoch::new(2).expect("epoch");
    let store = SqliteStore::open(path, OpenMode::Create { profile, epoch }, FixedClock)
        .expect("initialize");
    let scope = store
        .authorize(PrincipalId::new(3).expect("principal"))
        .expect("authorize");
    let window = store
        .issue_window(scope, NonZeroU32::new(10).expect("ttl"))
        .expect("issue");
    let command = Create {
        request: RequestId::new(4).expect("request"),
        download: Download {
            source: SourceId::new(5).expect("source"),
            output: OutputId::new(6).expect("output"),
        },
    };
    let request = Request {
        scope,
        window,
        command: Command::Create(command),
    };
    let Admission::Create {
        task, execution, ..
    } = store.prepare(request.clone()).expect("reserve")
    else {
        unreachable!("first request");
    };
    let assignment = Assignment {
        task,
        execution,
        session: Session {
            instance: InstanceId::new(7).expect("instance"),
            epoch: InstanceEpoch::new(8).expect("session"),
        },
    };
    store.close().expect("release initial writer");
    (
        OpenMode::Existing { profile, epoch },
        request,
        CommitPlan::create(command, assignment),
    )
}

fn assert_acceptance(db: &Connection, count: i64) {
    for table in [
        "tasks",
        "executions",
        "claims",
        "operations",
        "receipts",
        "outbox",
        "events",
    ] {
        let total: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count acceptance rows");
        assert_eq!(total, count, "{table}");
    }
    let cursor: i64 = db
        .query_row("SELECT high_water FROM event_cursor", [], |row| row.get(0))
        .expect("cursor");
    assert_eq!(cursor, count);
}

#[test]
fn second_writer_is_rejected_and_shutdown_releases_ownership() {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("writer");
    assert!(matches!(
        SqliteStore::open(&path, mode, FixedClock),
        Err(StoreError::Busy)
    ));
    store.close().expect("explicit shutdown");
    store.close().expect("idempotent shutdown");
    assert_eq!(store.prepare(request.clone()), Err(StoreFailure::Closed));
    assert_eq!(
        store.commit(request.clone(), plan),
        Err(StoreFailure::Closed)
    );
    let reopened = SqliteStore::open(&path, mode, FixedClock).expect("new owner");
    assert!(matches!(
        reopened.prepare(request),
        Ok(Admission::Create { .. })
    ));
}

#[test]
fn unsigned_identifiers_outside_sqlites_range_are_rejected_without_writes() {
    let (directory, mode, request, _) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("writer");
    let mut overflow = request.clone();
    overflow.window.serial = std::num::NonZeroU64::MAX;
    assert_eq!(store.prepare(overflow), Err(StoreFailure::OutOfRange));
    let oversized = TaskId::new(u64::MAX).expect("valid Rust task ID");
    assert_eq!(
        store.task(request.scope, oversized),
        Err(StoreFailure::OutOfRange)
    );
    assert_acceptance(&open::reader(&path).expect("independent reader"), 0);
}

#[test]
fn retrying_a_v3_reservation_binds_its_output_without_charging_a_second_slot() {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let db = Connection::open(&path).expect("fixture");
    db.execute("UPDATE identity_reservations SET output_id=NULL", [])
        .expect("original v3 reservation");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("restart");
    store
        .set_reservation_limit(request.scope.principal, Some(0))
        .expect("no new reservations");
    let Admission::Create { task, .. } = store
        .prepare(request.clone())
        .expect("original preparation")
    else {
        unreachable!("pending create")
    };
    assert_eq!(task, plan.next().execution().task);
    let Command::Create(mut create) = request.command else {
        unreachable!("create request")
    };
    create.download.output = OutputId::new(8).expect("different output");
    let changed = Request {
        command: Command::Create(create),
        ..request
    };
    assert_eq!(store.prepare(changed), Err(StoreFailure::RequestConflict));
    assert_eq!(
        store.commit(request, plan).expect("commit original").task,
        task
    );
}
