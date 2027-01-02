//! A pending piece must leave room for unrelated work on the same profile.

use super::*;
use ito_domain::SharingGoal;

pub(super) fn another_task(trial: &Trial) -> (Driver, Binding) {
    task_on_root(trial, &trial.root)
}

pub(super) fn task_on_root(trial: &Trial, root: &Root) -> (Driver, Binding) {
    let host = &trial.host;
    let client = trial.client;
    let first = host
        .files(root)
        .create(client.create(4, 12, 13), &targets())
        .expect("second task");
    let lifetime = BindingId::new(11).expect("second writer");
    let driver = Driver::with_writer(host.session, lifetime);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, root)
        .expect("second dispatch");
    let binding = Binding {
        attempt,
        id: lifetime,
    };
    let request = Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            task: first.task,
            expected: first.control_version,
            request: RequestId::new(5).expect("request"),
        }),
    };
    verify_selection(
        host,
        root,
        &driver,
        request,
        SelectionInput::new(binding, choice(&[file(7)])).expect("small selection"),
        Ok,
    );
    (driver, binding)
}

#[test]
fn a_pending_recheck_leaves_room_for_another_task_on_the_same_scheduler() {
    let (trial, saved) = restart::prepared();
    let (driver, other) = another_task(&trial);
    let host = &trial.host;
    let picker = Picker::replacement(&trial, saved.selection(), "test/1");
    let fresh = restart::handoff(&trial, &picker);
    let paused = trial.snapshot();
    let mut first = host.checkpoints(&picker);
    assert_eq!(first.recheck(fresh, None), Ok(false));
    let held = host.scheduler.usage().expect("pending permit");
    assert_eq!(held.messages, 1);
    assert!(held.bytes > 0);
    let observer = Observer::for_binding(&trial, other);
    let second = host.checkpoints(&observer);
    let completion = second
        .completion(other)
        .expect("completion alongside pending restart");
    assert_eq!(host.scheduler.usage(), Ok(held));
    let assessment = second
        .sharing(other, &SharingGoal::CONTINUOUS)
        .expect("sharing");
    assert_eq!(assessment.completion(), completion);
    assert_eq!(host.scheduler.usage(), Ok(held));
    let task_id = other.attempt.execution.task;
    let running = host.snapshot(trial.client.scope, task_id);
    host.service
        .submit(trial.client.pause(6, task_id, running.control_version()))
        .expect("pause");
    assert_eq!(host.controls(&driver).drive(other), Ok(Progress::Applied));
    let sealed = second.capture(other).expect("capture");
    assert_eq!(sealed.binding(), other);
    let confirmed = host.snapshot(trial.client.scope, task_id);
    assert_eq!(
        host.store.checkpoint(host.history, &confirmed),
        Ok(Some(sealed))
    );
    assert_eq!(observer.calls(), 3);
    assert_eq!(trial.snapshot(), paused);
    assert_eq!(&*picker.submitted.borrow(), &[2]);
    assert_eq!(host.scheduler.usage(), Ok(held));
    drop(first);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    let mut resumed = host.checkpoints(&picker);
    for done in [false, false, false, true] {
        assert_eq!(resumed.recheck(fresh, None), Ok(done));
    }
    assert_eq!(&*picker.submitted.borrow(), &[2, 6]);
    assert!(!trial.snapshot().rechecking());
    assert_eq!(host.snapshot(trial.client.scope, task_id), confirmed);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}
