//! A restored pause flag can be wrong in either direction. Survey both
//! directions together before planning controls against the backup intent.

use ito_contracts::{Client, Database, Host, fake};
use ito_domain::Desired;
use ito_ports::{
    acceptance::EngineService,
    driver::LiveWriter,
    lifecycle::{LifecycleDriver, LifecycleStore, Pending, Progress, Proposal},
};
use ito_runtime::{Dispatcher, lifecycle::drive};

use super::{Writer, check_writers, start};

fn change(
    host: &Host,
    client: Client,
    writer: &Writer,
    live: LiveWriter,
    request: u64,
    paused: bool,
) {
    let task = live.binding.attempt.execution.task;
    let version = host.snapshot(client.scope, task).control_version();
    let command = if paused {
        client.pause(request, task, version)
    } else {
        client.resume(request, task, version)
    };
    host.service.submit(command).expect("control intent");
    assert_eq!(
        drive(host.store.as_ref(), host.history, live.binding, writer),
        Ok(Progress::Applied)
    );
    assert_eq!(
        host.snapshot(client.scope, task).writers().all_paused(),
        paused
    );
}

#[test]
fn restored_intent_is_reconciled_against_each_writers_actual_pause_state() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let first = start(&host, client, &writer, 1, 30);
    let second = start(&host, client, &writer, 2, 31);
    change(&host, client, &writer, first, 3, true);
    host.store.backup(&backup.path()).expect("backup");
    change(&host, client, &writer, first, 4, false);
    change(&host, client, &writer, second, 5, true);
    host.close();

    let restored = backup.restore();
    let client = restored.client(1);
    let worker = Dispatcher::new(restored.store.clone(), restored.history);
    let current = [
        first,
        LiveWriter {
            paused: true,
            ..second
        },
    ];
    check_writers(&writer, restored.history, &current);
    for live in current {
        let task = restored.snapshot(client.scope, live.binding.attempt.execution.task);
        assert!(task.frozen_after_restore());
        assert_eq!(task.writers().binding_paused(live.binding), None);
    }
    assert!(worker.verify_restore(&writer).expect("fresh driver facts"));
    // Reopening must preserve the independently observed facts before
    // any control has had an opportunity to make the intent true again.
    let epoch = restored.history.epoch;
    restored.close();
    let restored = backup.reopen_at(epoch);
    for (live, desired) in current.into_iter().zip([Desired::Paused, Desired::Run]) {
        let id = live.binding.attempt.execution.task;
        let task = restored.snapshot(client.scope, id);
        assert_eq!(task.desired(), desired);
        assert_eq!(
            task.writers().binding_paused(live.binding),
            Some(live.paused)
        );
        assert_eq!(task.writers().all_paused(), live.paused);
        let step = || {
            drive(
                restored.store.as_ref(),
                restored.history,
                live.binding,
                &writer,
            )
        };
        assert_eq!(step(), Ok(Progress::Applied));
        assert_eq!(step(), Ok(Progress::Idle));
        assert_eq!(
            restored.snapshot(client.scope, id).writers().all_paused(),
            desired == Desired::Paused
        );
        assert_eq!(
            writer.request(&format!("append {}", fake::key(live.binding.attempt))),
            if desired == Desired::Paused {
                "paused"
            } else {
                "ok"
            }
        );
    }
    check_writers(
        &writer,
        restored.history,
        &[
            LiveWriter {
                paused: true,
                ..first
            },
            second,
        ],
    );
    assert_eq!(writer.calls(), 2);
}

#[test]
fn inspecting_an_inherited_pause_cannot_overwrite_a_later_survey() {
    for later_resume in [false, true] {
        let original = Database::temporary();
        let backup = Database::temporary();
        let host = original.create();
        let client = host.client(1);
        let root = tempfile::tempdir().expect("writer directory");
        let writer = Writer::start(host.session, root.path());
        let live = start(&host, client, &writer, 1, 30);
        let id = live.binding.attempt.execution.task;
        let version = host.snapshot(client.scope, id).control_version();
        host.service
            .submit(client.pause(2, id, version))
            .expect("pause");
        let plan = Proposal::for_binding(&host.snapshot(client.scope, id), live.binding)
            .expect("pause plan");
        let action = host
            .store
            .begin_control(host.history, plan)
            .expect("reserve");
        // The backup contains the right to send, but not the driver's reply.
        host.store.backup(&backup.path()).expect("backup");
        let reply = writer.control(action);
        assert_eq!(
            host.store.finish_control(host.history, action, reply),
            Ok(Progress::Applied)
        );
        if later_resume {
            change(&host, client, &writer, live, 3, false);
        }
        host.close();

        let restored = backup.restore();
        let client = restored.client(1);
        let worker = Dispatcher::new(restored.store.clone(), restored.history);
        let pending = || {
            restored
                .store
                .lifecycle(restored.history, live.binding)
                .expect("control")
                .pending
        };
        assert_eq!(pending(), Some(Pending::Inspect(action)));
        let delayed = writer.inspect_control(action);
        assert!(worker.verify_restore(&writer).expect("survey"));
        assert_eq!(pending(), None);
        let verified = restored.snapshot(client.scope, id);
        assert_eq!(verified.writers().all_paused(), !later_resume);
        assert_eq!(
            restored
                .store
                .finish_control(restored.history, action, delayed),
            Ok(Progress::Idle)
        );
        assert_eq!(restored.snapshot(client.scope, id), verified);
        let step = || {
            drive(
                restored.store.as_ref(),
                restored.history,
                live.binding,
                &writer,
            )
        };
        if later_resume {
            assert_eq!(step(), Ok(Progress::Applied));
        }
        assert_eq!(step(), Ok(Progress::Idle));
        check_writers(
            &writer,
            restored.history,
            &[LiveWriter {
                paused: true,
                ..live
            }],
        );
    }
}
