//! A complete stop notification for a different lifetime proves nothing.
//! Release waits for the last child to detach even after both locks are gone.

use std::{
    fs::{File, TryLockError},
    path::Path,
};

use ito_contracts::{Host, fake};
use ito_domain::{Binding, BindingId, OutputId};
use ito_ports::store::StoreFailure;
use ito_ports::{
    control::{ControlDriver, ControlStore, Outcome, Pending, Progress},
    recovery::RecoverySurvey,
};

use super::driver::Writer;

pub(super) fn assert_open(root: &Path, output: OutputId, index: usize) {
    let file = File::open(fake::child_path(root, output, index)).expect("managed output");
    assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
}

pub(super) fn drain(host: &Host, writer: &Writer, binding: Binding, root: &Path, output: OutputId) {
    let task = binding.attempt.execution.task;
    let poll = || host.controls(writer).drive(binding);
    assert_eq!(poll(), Ok(Progress::Stopping));
    let snapshot = host
        .store
        .control_snapshot(host.history, binding)
        .expect("stop issued");
    let Some(Pending::Inspect { action, offset: 0 }) = snapshot.pending else {
        panic!("stop must wait for proof");
    };
    let page = ito_ports::control::StopPageRequest {
        offset: 0,
        limit: 2,
    };
    let mut wrong = writer.inspect_control(action, page);
    wrong.action.binding.id = BindingId::new(999).expect("wrong lifetime");
    let Outcome::Stopping { children, .. } = &mut wrong.outcome else {
        panic!("sealed stop inventory");
    };
    for child in children {
        assert!(!child.stopped);
        child.stopped = true;
        child.closed = true;
        child.detached = true;
    }
    assert_eq!(
        host.store.record_control(host.history, wrong),
        Err(StoreFailure::UnmatchedReply)
    );

    let key = fake::key(binding.attempt);
    assert_eq!(writer.request(&format!("append {key}")), "ok");
    let still_registered = || {
        writer
            .survey(host.history)
            .expect("all groups settled")
            .writers
            .iter()
            .any(|live| live.binding == binding && live.output == output)
    };
    for index in 0..2 {
        let advance = || {
            assert!(
                !host
                    .recovery(writer)
                    .release(task)
                    .expect("stop incomplete")
            );
            assert_eq!(writer.request(&format!("advance {key} {index}")), "ok");
            poll()
        };
        assert_eq!(advance(), Ok(Progress::Stopping)); // Stopped, still open.
        assert_open(root, output, index);
        assert_eq!(advance(), Ok(Progress::Stopping)); // Closed, still attached.
        let path = fake::child_path(root, output, index);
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
            assert!(still_registered());
            assert_open(root, output, 1);
        } else {
            assert!(still_registered()); // Last file closed, but still attached.
            assert_eq!(advance(), Ok(Progress::Drained));
            assert!(!still_registered());
        }
    }
    assert_eq!(poll(), Ok(Progress::Idle));
}
