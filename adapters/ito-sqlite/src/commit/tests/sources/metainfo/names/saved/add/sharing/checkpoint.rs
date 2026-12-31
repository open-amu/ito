//! Without a managed policy, an independent host still owns the policy
//! carried by its checkpoint. An explicit edit supersedes that setting.

use super::*;
use ito_domain::{CheckpointSerial, Selection, SharingSample, SharingStats};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, DriverFormat, MeterBaseline},
    delivery::DeliveryStore,
    sharing::SharingStore,
};

fn confirmed(store: &SqliteStore, task: &Task) -> Result<Task> {
    let bound = bind(store, dispatch(store, task)?.next())?;
    let epoch = store.history().epoch.get();
    store.writer.transact(move |db| {
        let choice = initial(Start::Run).input.choice().clone();
        let flags = choice.priorities(choice.manifest()).expect("flags");
        let readback = choice.confirm(choice.manifest(),choice.selection_version(),&flags).expect("readback");
        let binding = bound.writers().bindings().next().expect("live");
        db.execute(
            "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
             VALUES(?1,?2,?3,'select','applied',?4,?5)",
            [epoch,bound.execution().id.get(),binding.id.get(),choice.manifest_id().get(),choice.selection_version().get()]
        )?;
        selection_reply(db,&bound,binding,&readback)
    })?;
    current(store, task)
}

fn snapshot(serial: u64, binding: Binding, choice: &Selection) -> Checkpoint {
    let stats = SharingStats::new(SharingSample {
        binding,
        monotonic_ms: serial,
        downloaded_bytes: 1,
        uploaded_bytes: 0,
    });
    Checkpoint::new(
        CheckpointSerial::new(serial).expect("serial"),
        binding,
        choice.clone(),
        Capture {
            format: DriverFormat::new("fixture/1").expect("format"),
            verified: vec![true, false],
            downloaded_bytes: 1,
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: false,
        },
        MeterBaseline::Open(stats),
    )
    .expect("capture")
}

#[test]
fn an_explicit_stop_fences_old_settings_and_even_a_new_conflicting_capture() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let history = store.history();
    let (receipt, task) = add(&store, request, create, Start::Run)?;
    let running = confirmed(&store, &task)?;
    let binding = running.writers().bindings().next().expect("writer");
    let (choice, _, _) = store.group(history, &running).expect("confirmed");
    let seed = SharingPolicy::Always(SharingGoal::CONTINUOUS);
    let configure =
        CommitPlan::configure_sharing(&running, snapshot(1, binding, &choice), seed.clone())
            .expect("host");
    store
        .save_sharing(history, configure.clone())
        .expect("independent configuration");
    let configured = configure.next();
    let early = store.task_details(
        request.scope,
        &[(receipt.task, receipt.control_version, receipt.revision)],
    )?;
    assert_eq!(
        early[0].intent, None,
        "a first grant cannot appear on creation"
    );
    assert_eq!(
        store
            .sharing_status(history, configured)
            .expect("prior setting")
            .policy,
        seed
    );
    assert!(configured.completion().expect("sealed").wanted_complete());
    let (off, disable) = edit(request, configured, 8, SharingIntent::default());
    let late = CommitPlan::authorize_sharing(
        history,
        configured,
        snapshot(2, binding, &choice),
        seed.clone(),
    )
    .expect("old grant");
    let accepted = store.commit(off, disable.clone()).expect("explicit stop");
    let stopped = disable.next();
    assert_eq!(configured.checkpoint_serial(), stopped.checkpoint_serial());
    assert_eq!(configured.completion(), stopped.completion());
    assert_eq!(
        store.save_sharing(history, late),
        Err(StoreFailure::StalePlan)
    );
    let status = store.sharing_status(history, stopped).expect("new intent");
    assert_eq!(status.policy, SharingPolicy::Disabled);
    assert!(status.latest.is_none());
    let fresh = snapshot(2, binding, &choice);
    for conflict in [
        CommitPlan::configure_sharing(stopped, fresh.clone(), seed.clone()).expect("host"),
        CommitPlan::authorize_sharing(history, stopped, fresh, seed).expect("send"),
    ] {
        assert_eq!(
            store.save_sharing(history, conflict),
            Err(StoreFailure::StalePlan)
        );
    }
    let db = open::reader(&path)?;
    assert_eq!(
        intent(&db, receipt.task, accepted.control_version)?,
        Some(SharingIntent::default())
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM checkpoints", [], |r| r
            .get::<_, u64>(0))?,
        1
    );
    assert_eq!(current(&store, stopped)?, *stopped);
    let mut next = stopped.execution();
    next.id = store.next_execution(history).expect("next");
    next.generation = Generation::new(2).expect("successor");
    next.session.epoch = InstanceEpoch::new(9).expect("session");
    let retirement =
        CommitPlan::retire(stopped, next, RetirementCompletion::Preserve).expect("retire");
    let ready = retirement.next().clone();
    store.writer.transact(move |db| retire(db, &retirement))?;
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let delivery = store
        .delivery_snapshot(history, receipt.task)
        .expect("read")
        .expect("task");
    assert_eq!(delivery.task, ready);
    assert!(ready.completion().expect("retained").wanted_complete());
    assert!(!delivery.sharing_due, "older host seed revived");
    assert_eq!(store.commit(off, disable), Ok(accepted));
    store.close()
}
