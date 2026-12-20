//! A complete stop notification for a different lifetime proves nothing.
//! Release waits for the last child to detach even after both locks are gone.

use std::{
    fs::{File, TryLockError},
    path::Path,
};

use ito_contracts::{Host, fake};
use ito_domain::{Binding, BindingId};
use ito_ports::lifecycle::{Failure, LifecycleDriver, LifecycleStore, Outcome, Pending, Progress};
use ito_runtime::{Dispatcher, lifecycle::drive};

use super::driver::Writer;

pub(super) fn assert_open(root: &Path, index: usize) {
    let file = File::open(root.join(format!("child-{index}"))).expect("managed output");
    assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
}

pub(super) fn drain(host: &Host, writer: &Writer, binding: Binding, root: &Path) {
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let task = binding.attempt.execution.task;
    let poll = || drive(host.store.as_ref(), host.history, binding, writer);
    assert_eq!(poll(), Ok(Progress::Stopping));
    let snapshot = host
        .store
        .lifecycle(host.history, binding)
        .expect("stop issued");
    let Some(Pending::Inspect(action)) = snapshot.pending else {
        panic!("stop must wait for proof");
    };
    let mut wrong = writer.inspect_control(action);
    wrong.action.binding.id = BindingId::new(999).expect("wrong lifetime");
    let Outcome::Stopping(children) = &mut wrong.outcome else {
        panic!("sealed stop inventory");
    };
    for child in children {
        assert!(!child.stopped);
        child.stopped = true;
        child.closed = true;
        child.detached = true;
    }
    assert_eq!(
        host.store.record(host.history, wrong),
        Err(Failure::UnmatchedEvidence)
    );

    let key = fake::key(binding.attempt);
    assert_eq!(writer.request(&format!("append {key}")), "ok");
    for index in 0..2 {
        let advance = || {
            assert!(!dispatcher.release(task).expect("stop incomplete"));
            assert_eq!(writer.request(&format!("advance {key} {index}")), "ok");
            poll()
        };
        assert_eq!(advance(), Ok(Progress::Stopping)); // Stopped, still open.
        assert_open(root, index);
        assert_eq!(advance(), Ok(Progress::Stopping)); // Closed, still attached.
        let path = root.join(format!("child-{index}"));
        File::open(&path)
            .expect("file kept")
            .try_lock()
            .expect("writer closed");
        assert_eq!(
            std::fs::read_to_string(path).expect("contents"),
            "started\nsurvived\nsurvived\n"
        );
        if index == 0 {
            assert_eq!(advance(), Ok(Progress::Stopping)); // Only one detached.
            assert_open(root, 1);
        } else {
            assert_eq!(advance(), Ok(Progress::Drained));
        }
    }
    assert_eq!(poll(), Ok(Progress::Idle));
}
