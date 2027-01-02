//! A revoked client must not recover the old grant. The host may inspect
//! the exact applied resume whose result and fallback failed to commit.

use super::*;
use ito_ports::{
    control::{
        Action, ActionKind, ControlDriver, ControlStore, Outcome, Pending, Report, StopPageRequest,
    },
    store::History,
};
use ito_runtime::{ServiceError, WorkerError};
use rusqlite::Connection;

fn deliver(
    command: &str,
    driver: &Libtorrent<WriteHandle>,
    binding: Binding,
    history: History,
    kind: ActionKind,
) -> Report {
    let (head, number) = command.rsplit_once(' ').expect("action");
    let verb = match kind {
        ActionKind::Pause => "pause",
        ActionKind::Resume => "resume",
        ActionKind::Stop | ActionKind::Select(_) => panic!("unexpected control"),
    };
    assert_eq!(
        head,
        format!(
            "{} {} {} {} {}",
            verb,
            fake::key(binding.attempt),
            binding.id.get(),
            history.profile.get(),
            history.epoch.get()
        )
    );
    let action = Action {
        history,
        binding,
        kind,
        id: number.parse().expect("action ID"),
        legacy_stop_attempt: None,
    };
    let page = StopPageRequest {
        offset: 0,
        limit: 1,
    };
    let sent = driver.control(action, page);
    assert_eq!(sent.action, action);
    assert_eq!(sent.outcome, Outcome::Unknown);
    let reply = wait(|| {
        let report = driver.inspect_control(action, page);
        (report.outcome != Outcome::Unknown).then_some(report)
    });
    assert_eq!(reply.action, action);
    assert_eq!(reply.outcome, Outcome::Applied);
    let state = driver.pump(binding).expect("readback");
    assert_eq!(state.paused, kind == ActionKind::Pause);
    assert_eq!(state.network_bytes, 0);
    reply
}

#[test]
fn revocation_survives_a_killed_host_and_the_lost_resume_is_recovered_by_its_original_key() {
    let mut t = Trial::new(pieces::metadata(), 64);
    let initial = t.confirm(&[file(2)]);
    let id = initial.execution().task;
    let history = t.host.history;
    let before = t.db.totals();
    let old = t.client;
    let pause = old.pause(3, id, initial.control_version());
    t.host.close();
    let mut child = peer::Peer::start("motion", &t.db.path().canonicalize().expect("database"));
    let command = child.request(&format!(
        "{} {} {}",
        id.get(),
        old.scope.authorization.get(),
        old.window.serial
    ));
    let paused = deliver(&command, &t.driver, t.binding, history, ActionKind::Pause);
    let command = child.request("applied");
    let resumed = deliver(&command, &t.driver, t.binding, history, ActionKind::Resume);
    assert!(paused.action.id < resumed.action.id);
    // Hold the real reply outside the host until both result paths will fail.
    let injection = Connection::open(t.db.path()).expect("fault injector");
    injection
        .execute_batch(
            "CREATE TRIGGER fail_resume BEFORE UPDATE ON control_actions WHEN OLD.kind='resume'
         BEGIN SELECT RAISE(ABORT,'injected failure'); END;",
        )
        .expect("reject update");
    let marker = child.request("applied");
    child.crash();
    injection
        .execute_batch("DROP TRIGGER fail_resume")
        .expect("restore writes");
    drop(injection);
    t.host = t.db.reopen_after_kill();
    let lost = t.db.totals();
    assert_eq!(
        (lost.claims, lost.events, lost.receipts),
        (1, before.events + 3, before.receipts + 2)
    );
    let service = &t.host.service;
    let denied = ServiceError::Storage(StoreFailure::Unauthorized);
    assert_eq!(service.submit(pause.clone()), Err(denied));
    assert_eq!(service.receipt(old.scope, pause.command.id()), Err(denied));
    assert_eq!(service.task(old.scope, id), Err(denied));
    t.client = t.host.client(1);
    let scope = t.client.scope;
    assert_ne!(old.window, t.client.window);
    assert_eq!(scope.authorization.get(), old.scope.authorization.get() + 2);
    assert_eq!(service.submit(pause.clone()), Err(denied));
    let accepted = service
        .receipt(scope, pause.command.id())
        .expect("query")
        .expect("pause");
    let resume = old.resume(4, id, accepted.control_version);
    let restarted = service
        .receipt(scope, resume.command.id())
        .expect("query")
        .expect("resume");
    assert_eq!(
        marker,
        format!(
            "revoked {} {}",
            accepted.operation.get(),
            restarted.operation.get()
        )
    );
    for (request, receipt) in [(pause, accepted), (resume, restarted)] {
        assert_eq!(
            service.submit(Request {
                scope,
                ..request.clone()
            }),
            Ok(receipt)
        );
        assert_eq!(
            service.submit(Request {
                scope,
                window: t.client.window,
                ..request
            }),
            Err(ServiceError::Storage(StoreFailure::RequestConflict))
        );
    }
    let pending = t.snapshot();
    assert_eq!(pending.desired(), Desired::Run);
    assert!(pending.writers().all_paused());
    assert!(!t.settle().paused);
    assert_eq!(pending.control_version(), restarted.control_version);
    assert_eq!(pending.revision(), restarted.revision);
    let action = resumed.action;
    assert_eq!(
        t.host
            .store
            .control_snapshot(history, t.binding)
            .expect("lost result")
            .pending,
        Some(Pending::Inspect { action, offset: 0 })
    );
    let worker = t.host.controls(&t.driver);
    let mut wrong = resumed.clone();
    wrong.action.binding.id = ito_domain::BindingId::new(99).expect("other lifetime");
    assert_eq!(worker.observe(wrong), Err(WorkerError::UnmatchedReply));
    assert_eq!(worker.retry_inspection(action), Ok(Progress::Uncertain));
    assert_eq!(t.db.totals(), lost);
    assert_eq!(t.snapshot(), pending);
    let mut hints = Vec::new();
    let page = t
        .host
        .recovery(&t.driver)
        .recover_page_with_progress(None, NonZeroU16::MIN, |writer, progress| {
            hints.push((writer, progress))
        })
        .expect("inspect");
    assert_eq!(
        page,
        [Recovered {
            task: id,
            state: Ok(RecoveryState::Retained)
        }]
    );
    assert_eq!(hints, [(t.binding, Progress::Applied)]);
    let current = t.snapshot();
    assert!(!current.writers().all_paused());
    assert_eq!(current.revision().get(), pending.revision().get() + 1);
    assert_eq!(worker.observe(resumed), Ok(Progress::Applied));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Idle));
    assert_eq!(t.snapshot(), current);
    assert_eq!(t.db.totals().events, lost.events + 1);
    let actions: u64 =
        t.db.reader()
            .query_row(
                "SELECT count(*) FROM control_actions WHERE kind IN ('pause','resume')",
                [],
                |row| row.get(0),
            )
            .expect("persisted control actions");
    assert_eq!(actions, 2);
    t.driver.close().expect("close");
}
