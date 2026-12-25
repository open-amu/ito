//! An inherited choice may survive the loss of its priority reply. Only
//! the original sealed selection supplies candidates to another restart.

use super::*;
use ito_domain::SelectionStatus;
use ito_ports::control::{ActionKind, ControlStore, Pending, SelectionControlStore};

pub(super) fn successor(
    host: &Host,
    task: &Task,
    manifest: ManifestId,
    metadata: &[u8],
) -> (Session, Libtorrent<WriteHandle>) {
    let old = task.execution().session;
    let session = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("fresh owner"),
        ..old
    };
    let driver = wait(|| {
        match Libtorrent::new(
            session,
            host.history,
            task.download(),
            manifest,
            metadata.to_vec(),
            64,
        ) {
            Ok(driver) => Some(driver),
            Err(DriverError::Pending) => None,
            Err(error) => panic!("register fresh session: {error:?}"),
        }
    });
    (session, driver)
}

pub(super) fn pending(host: &Host, task: &Task, binding: Binding) -> NonZeroU64 {
    assert!(task.rechecking());
    assert_eq!(task.checkpoint_serial(), None);
    assert_eq!(task.execution().generation.get(), 2);
    assert_eq!(task.writers().binding_paused(binding), Some(true));
    let Some(SelectionStatus::Pending(key)) = task.selection() else {
        panic!("inherited priorities must await readback")
    };
    assert_eq!(key.selection_version.get(), 1);
    let view = host
        .store
        .control_snapshot(host.history, binding)
        .expect("original action");
    assert_eq!(view.task, *task);
    let Some(Pending::Inspect { action, offset: 0 }) = view.pending else {
        panic!("no inherited reply due")
    };
    assert_eq!(action.binding, binding);
    assert_eq!(action.history, host.history);
    assert_eq!(action.kind, ActionKind::Select(key));
    action.id
}

pub(super) fn hold(host: &Host, path: &Path, id: TaskId) -> ! {
    let root = crash::register_after_kill(path, host.history.profile);
    #[cfg(windows)]
    crash::drain_after_kill(
        &root,
        &host.store.manifest(host.history, id).expect("group"),
    );
    let client = host.client(1);
    let snapshot = || host.snapshot(client.scope, id);
    let initial = snapshot();
    let prior = host
        .store
        .checkpoint(host.history, &initial)
        .expect("snapshot")
        .expect("sealed");
    let saved = prior.selection();
    assert_eq!(saved.selection_version().get(), 2);
    assert_eq!(saved.files(), [file(1), file(2)]);
    let (session, driver) = successor(host, &initial, saved.manifest_id(), &pieces::metadata());
    let attempt = host
        .checkpoints(&driver)
        .restart(id, session, &root)
        .expect("first takeover");
    let binding = snapshot()
        .writers()
        .bindings()
        .next()
        .expect("second writer");
    assert_eq!(binding.attempt, attempt);
    wait(|| {
        let observed = driver.pump(binding).expect("disk");
        assert_eq!(observed.network_bytes, 0);
        (observed.checked && observed.idle).then_some(())
    });
    let controls = host.controls(&driver);
    let paused = wait(|| {
        let step = controls.drive(binding).expect("pause");
        (!matches!(
            step,
            Progress::Uncertain | Progress::Paging | Progress::Stopping
        ))
        .then_some(step)
    });
    assert_eq!(paused, Progress::Applied);
    let Some(SelectionStatus::Pending(key)) = snapshot().selection() else {
        panic!("missing inherited selection")
    };
    let (choice, _, _) = host
        .store
        .selection_files(host.history, binding, key)
        .expect("inherited files");
    assert_eq!(choice.manifest(), saved.manifest());
    assert_eq!(choice.files(), saved.files());
    assert_eq!(
        controls.drive_selection(binding, &root),
        Ok(Progress::Uncertain)
    );
    let waiting = snapshot();
    let action = pending(host, &waiting, binding);
    assert_eq!(host.store.candidates(host.history, &waiting), Ok(prior));
    barrier(action.get())
}
