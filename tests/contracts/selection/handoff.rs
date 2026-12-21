//! A successful release hands the retained directory to its next owner.
//! Even an abandoned selection must not create files after that handoff.

use super::{
    interleaved::{Interleaved, SyncPoint},
    *,
};
use ito_ports::{acceptance::Receipt, files::FileStore};
use ito_runtime::{Files, ServiceError, SystemClock};
use std::{fs, sync::mpsc::sync_channel, thread};

fn overlap<T>(
    t: &Trial,
    point: SyncPoint,
    interrupt: impl FnOnce() -> T,
) -> (Result<Receipt, ServiceError>, T) {
    let host = &t.host;
    let root = &t.root;
    let request = t.request(2);
    let input = t.input(choice(&[file(7)]));
    thread::scope(|scope| {
        let (arrived, waiting) = sync_channel(0);
        let (resume, proceed) = sync_channel(0);
        let worker = scope.spawn(move || {
            let interleaved = Interleaved {
                root,
                interrupt: &|reached| {
                    if point == reached {
                        arrived.send(()).expect("notify host");
                        proceed.recv().expect("host finished");
                    }
                    Ok(())
                },
            };
            Files::new(
                host.store.as_ref(),
                host.history,
                &interleaved,
                host.session,
                &host.scheduler,
                &SystemClock,
            )
            .select(request, input)
        });
        waiting
            .recv()
            .expect("selection reached synchronization point");
        drop(waiting);
        let observed = interrupt();
        resume.send(()).expect("selection still running");
        (worker.join().expect("selection worker"), observed)
    })
}

fn stop(t: &Trial) {
    let current = t.snapshot();
    let remove = t
        .client
        .remove(3, current.execution().task, current.control_version());
    t.host.service.submit(remove).expect("removed");
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Drained)
    );
}

fn member_count(t: &Trial) -> impl Fn() -> usize {
    let group = t
        .host
        .store
        .manifest(t.host.history, t.binding.attempt.execution.task)
        .expect("retained container");
    move || {
        fs::read_dir(t._dir.path().join(group.name()))
            .expect("members")
            .count()
    }
}

#[test]
fn a_handoff_after_admission_prevents_even_an_unclaimed_candidate() {
    let t = Trial::new();
    let task = t.binding.attempt.execution.task;
    let count = member_count(&t);
    let before = count();
    let (result, handoff) = overlap(&t, SyncPoint::BeforeGuard, || {
        stop(&t);
        assert_eq!(t.host.files(&t.root).release(task), Ok(true));
        assert_eq!(count(), before);
        (t.snapshot(), t.db.totals())
    });
    assert_eq!(result, Err(StoreFailure::StalePlan.into()));
    assert_eq!(count(), before, "no allocation after handoff");
    assert_eq!((t.snapshot(), t.db.totals()), handoff);
    assert_eq!(t.counts(), (0, 0, 0, 0));
    assert_eq!(t.driver.sends.get(), 0);
}

#[test]
fn the_recheck_under_the_guard_rejects_a_changed_task_even_if_all_claims_remain() {
    let t = Trial::new();
    let current = t.snapshot();
    let count = member_count(&t);
    let before = count();
    let (result, paused) = overlap(&t, SyncPoint::AfterGuard, || {
        let command = t
            .client
            .pause(3, current.execution().task, current.control_version());
        t.host.service.submit(command).expect("pause");
        (t.snapshot(), t.db.totals())
    });
    assert_eq!(result, Err(StoreFailure::StalePlan.into()));
    assert_eq!(count(), before);
    assert_eq!((t.snapshot(), t.db.totals()), paused);
    assert_eq!(t.counts(), (0, 0, 0, 0));
    assert_eq!(t.driver.sends.get(), 0);
}

#[test]
fn a_selection_in_preparation_excludes_release_until_the_rejected_commit_returns() {
    for point in [SyncPoint::BeforeAllocation, SyncPoint::BeforePin] {
        let t = Trial::new();
        let task = t.binding.attempt.execution.task;
        let files = t.host.files(&t.root);
        let (result, stopped) = overlap(&t, point, || {
            stop(&t);
            assert_eq!(files.release(task), Ok(false), "{point:?}");
            (t.snapshot(), t.db.totals())
        });
        assert_eq!(result, Err(StoreFailure::StalePlan.into()));
        assert_eq!((t.snapshot(), t.db.totals()), stopped);
        assert_eq!(t.counts(), (0, 0, 0, 0));
        assert_eq!(t.driver.sends.get(), 0);
        assert_eq!(files.release(task), Ok(true));
        assert!(t.snapshot().is_released());
    }
}
