//! Step a real incomplete writer with a file blocker. Freeze its file
//! observation while the coordinator offers a slot before and after cancel.

use super::super::*;
use crate::{FileId, ProfileClient, fixture};
use ito_ports::control::Progress;
use ito_runtime::Controls;

impl SessionWorker<'_> {
    pub(crate) fn with_blocked_reader(
        app: &ProfileClient,
        task_id: TaskId,
        signal: &Signal,
        mut sample: impl FnMut(),
    ) {
        let shared = &app.shared;
        let root = shared.output(task_id).expect("root").root;
        let store = &*shared.store;
        let history = store.history();
        let task = app.task(task_id).expect("queued");
        let session = task.execution().session;
        shared.lock.register(session).expect("register");
        let driver = Arc::new(
            Driver::new(
                session,
                history,
                task.download(),
                task.latest_selection().expect("choice").manifest_id,
                fixture::TORRENT.to_vec(),
                64,
            )
            .expect("writer"),
        );
        let mut worker = SessionWorker {
            shared,
            signal,
            driver: &driver,
            root: &root,
            task_id,
            privacy: SourcePrivacy::Public,
            checkpoints: Checkpoints::new(
                store,
                history,
                &*driver,
                &shared.scheduler,
                &shared.clock,
            ),
            received: 0,
            checked: false,
            inspection: None,
            waiter: None,
            transfer: Transfer::Idle,
            hold: Hold::default(),
            sharing: None,
            flow: None,
            network: network::Route::default(),
        };
        shared
            .playback
            .register(task_id, driver.clone())
            .expect("playback");
        worker
            .act(DriveAction::Dispatch, &task, None)
            .expect("dispatch");
        let bound = app.task(task_id).expect("bound");
        let binding = bound.writers().bindings().next().expect("writer");
        fixture::eventually(|| {
            let state = driver.pump(binding).expect("checked");
            state.checked && state.idle
        });
        let controls = Controls::new(store, history, &*driver, &shared.scheduler);
        fixture::eventually(|| {
            controls
                .drive_selection(binding, worker.root)
                .expect("selection")
                == Progress::Applied
        });
        worker.checkpoints.periodic(binding).expect("checkpoint");
        let current = app.task(task_id).expect("running");
        assert_eq!(current.completion(), Some(Completion::Incomplete));
        let reader = app
            .open_reader(
                task_id,
                FileId::new(2).expect("file"),
                Duration::from_secs(10),
            )
            .expect("live reader");
        worker.hold_files(Some(binding));
        assert!(worker.hold.idle(&current, None));
        assert!(!shared.playback.idle(task_id));
        signal.publish(
            &current,
            worker
                .idle(&current)
                .then_some(ito_engine::drive::queue::YieldOrder::Idle),
        );
        sample();
        assert!(!worker.yield_slot(&current, false));
        reader.cancel();
        fixture::eventually(|| shared.playback.idle(task_id));
        signal.publish(
            &current,
            worker
                .idle(&current)
                .then_some(ito_engine::drive::queue::YieldOrder::Idle),
        );
        sample();
        assert!(worker.yield_slot(&current, false));
        assert!(signal.begin_yield(signal.waiting().expect("waiting"), false));
        assert_eq!(app.task(task_id), Ok(current.clone()));
        worker.retire(&current).expect("retire");
        Arc::into_inner(driver)
            .expect("sole owner")
            .close()
            .expect("join");
        shared.lock.retire(session).expect("release");
    }
}
