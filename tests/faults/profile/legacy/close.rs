//! Closing before the final inherited writer gets a slot must still
//! settle that execution before certifying an empty writer set.

use super::*;
use ito_domain::{Attempt, CreateAttempt};
use ito_ports::{
    files::{FileStore, WriteLease},
    store::Claim,
};
use std::fs::{self, File};

const TEST: &str =
    "profile::faults::legacy::close::close_retires_a_proven_old_writer_still_waiting_for_a_slot";
const UNANSWERED: &str =
    "profile::faults::legacy::close::close_retires_an_unanswered_create_with_a_proven_exit";

fn old_writers(database: &Path, path: &Path, unanswered: bool) -> ! {
    let (store, lock) = ProcessLock::create(database, SystemClock).expect("create");
    let host = Host::from_store(store);
    let root = Root::register_downloads(path, host.history.profile).expect("root");
    let files = ito_runtime::Files::per_task(&*host.store, host.history, &root, &host.scheduler);
    for number in 1..=9 {
        let creator = host.client(1);
        let receipt = files
            .create(
                creator.create(
                    creator.window.request_id().expect("request").get(),
                    number,
                    number,
                ),
                &managed::boundary_targets(),
            )
            .expect("old admission");
        let task = host.snapshot(creator.scope, receipt.task);
        let owner = task.execution();
        lock.register(owner.session).expect("old registration");
        let attempt = CreateAttempt {
            execution: owner,
            number: Attempt::new(1).expect("first"),
        };
        let plan =
            ito_engine::plan_dispatch(&task, attempt, Claim::held_by(&task), None).expect("plan");
        let manifest = host
            .store
            .manifest(host.history, receipt.task)
            .expect("group");
        let lease = WriteLease::acquire(&root, manifest).expect("pin");
        host.store
            .dispatch_files(host.history, plan, &lease, None)
            .expect("dispatch");
        let (_, writer) = lease.into_handle();
        if number == 9 && unanswered {
            owner::hold(receipt, host.snapshot(creator.scope, receipt.task));
        }
        let bound = host.observe(
            &host.snapshot(creator.scope, receipt.task),
            ito_contracts::writer(attempt, number),
        );
        if number == 9 {
            owner::hold(receipt, bound);
        }
        // The first eight backends closed without committing retirement.
        drop(writer);
        lock.retire(owner.session).expect("return registration");
    }
    unreachable!("the ninth writer must remain live")
}

#[test]
fn close_retires_a_proven_old_writer_still_waiting_for_a_slot() {
    close_with_ninth(TEST, false);
}

#[test]
fn close_retires_an_unanswered_create_with_a_proven_exit() {
    close_with_ninth(UNANSWERED, true);
}

fn close_with_ninth(test: &str, unanswered: bool) {
    if !crash::temp_exit_proof() {
        return;
    }
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("private root");
        old_writers(Path::new(&database), Path::new(&root), unanswered);
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let last = owner::kill(&db.path(), root.path(), test, 0);
    let before = db.totals();
    assert_eq!(before.claims, 9);
    // Hold every group lock across close admission. The coordinator
    // cannot recycle any of the first eight slots until we allow it.
    let guards: Vec<_> = fs::read_dir(root.path().join(".ito"))
        .expect("groups")
        .map(|entry| entry.expect("entry"))
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".ito-lease-")
        })
        .map(|entry| {
            let guard = File::open(entry.path()).expect("group");
            crash::retry_busy(
                || guard.try_lock_shared(),
                |error| matches!(error, fs::TryLockError::WouldBlock),
            )
            .expect("hold drain");
            guard
        })
        .collect();
    assert_eq!(guards.len(), 9);
    let profile = reopen(&db.path(), root.path());
    let app = client(&profile);
    eventually(|| {
        app.task_view(last.task).expect("status").status.activity
            == Activity::Waiting(ito_profile::WaitReason::Capacity)
    });
    let old = app.task_view(last.task).expect("old").record;
    assert_eq!(active_execution(&db.path(), last.task), last.writer);
    if unanswered {
        assert!(matches!(old.creation, CreationStage::Uncertain));
    }
    assert_eq!(
        profile.shutdown(Duration::ZERO),
        Ok(ShutdownState::TimedOut)
    );
    drop(guards);
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    let after = db.totals();
    assert_eq!(after.claims, before.claims);
    assert_eq!(after.operations, before.operations);
    assert_eq!(after.receipts, before.receipts);
    assert_eq!(after.executions, before.executions + 9);
    // Startup publishes the unanswered dispatch as uncertain before the
    // nine retirement events. The original receipt never changes.
    assert_eq!(
        after.events,
        before.events + if unanswered { 10 } else { 9 }
    );
    assert_eq!(after.effects, before.effects + 9);
    let next = reopen(&db.path(), root.path());
    let app = client(&next);
    verify_receipt(&db, &app, &last);
    let current = app.task_view(last.task).expect("retired").record;
    assert_eq!(current.creation, CreationStage::Ready);
    assert_ne!(active_execution(&db.path(), last.task), last.writer);
    assert_eq!(
        next.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn immediate_close_after_a_kill_requires_the_original_exit_proof() {
    if !crash::temp_exit_proof() {
        return;
    }
    let test = "profile::faults::legacy::close::immediate_close_after_a_kill_requires_the_original_exit_proof";
    for proved in [true, false] {
        let (db, root, last) = kill_legacy(test, false);
        let before = db.totals();
        if !proved {
            fs::rename(
                db.path().with_extension("db.ito-life"),
                db.path().with_extension("old"),
            )
            .expect("remove coverage");
        }
        let profile = reopen(&db.path(), root.path());
        let result = profile.shutdown(Duration::from_secs(20));
        if !proved {
            assert_eq!(
                result,
                Err(ProfileError::Storage(StoreFailure::UnmatchedBinding))
            );
            assert_eq!(profile.shutdown(Duration::ZERO), result);
            assert_eq!(db.totals(), before);
            continue;
        }
        assert_eq!(result, Ok(ShutdownState::Clean));
        let next = reopen(&db.path(), root.path());
        let app = client(&next);
        verify_receipt(&db, &app, &last);
        let task = app.task_view(last.task).expect("still owned").record;
        assert_eq!(task.creation, CreationStage::Ready);
        assert!(task.latest_selection.is_some());
        assert!(!matches!(
            task.selection,
            Some(SelectionStatus::Confirmed(_))
        ));
        assert_eq!(db.totals().claims, before.claims);
        assert_eq!(
            next.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
    }
}
