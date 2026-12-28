//! A denied native ticket can outlive a granted change. Only a fresh
//! stop may collect closure evidence, never inspection of that change.

mod writer;

use super::super::Libtorrent;
use super::*;
use ito_domain::{
    Attempt, CreateAttempt, Download, Execution, ExecutionId, FileId, Generation, InstanceEpoch,
    InstanceId, ManifestId, OutputId, Session, SourceId, TaskId,
};
use ito_ports::{
    control::{Action, ActionKind, ControlDriver, Outcome, SelectionDriver, StopPageRequest},
    delivery::CreateEvidence,
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
use std::{num::NonZeroU64, time::Duration};
use writer::{Fault, Pins, Writer};

const PAGE: StopPageRequest = StopPageRequest {
    offset: 0,
    limit: 3,
};

fn wait<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(result) = poll() {
            return result;
        }
        assert!(Instant::now() < deadline, "native operation did not settle");
        std::thread::yield_now();
    }
}

fn interrupt(fault: Fault) -> (Libtorrent<Writer>, Action) {
    let history = History {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("store"),
    };
    let session = Session {
        instance: InstanceId::new(1).expect("instance"),
        epoch: InstanceEpoch::new(1).expect("epoch"),
    };
    let download = Download {
        source: SourceId::new(1).expect("source"),
        output: OutputId::new(1).expect("output"),
    };
    let attempt = CreateAttempt {
        execution: Execution {
            task: TaskId::new(1).expect("task"),
            id: ExecutionId::new(1).expect("execution"),
            generation: Generation::new(1).expect("generation"),
            session,
        },
        number: Attempt::new(1).expect("attempt"),
    };
    let manifest = ManifestId::new(1).expect("manifest");
    let metadata = b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:\
        \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";
    let driver = Libtorrent::new(session, history, download, manifest, metadata.to_vec(), 64)
        .expect("registration");
    let CreateEvidence::Bound(binding) = driver
        .call(move |owner| {
            owner
                .lifetime
                .bind(attempt, download, Some(0), Writer::new(fault))
        })
        .expect("dispatch")
    else {
        panic!("missing binding");
    };
    let action = |number, kind| Action {
        history,
        binding,
        id: NonZeroU64::new(number).expect("action"),
        kind,
        legacy_stop_attempt: None,
    };
    let settled = || {
        wait(|| {
            let observation = driver.pump(binding).expect("pump");
            (observation.checked && observation.idle).then_some(observation)
        })
    };
    let first = Selection::new(
        &settled().manifest,
        manifest,
        &[FileId::new(1).expect("payload")],
    )
    .expect("selection");
    let initial = action(1, ActionKind::Select(first.key()));
    driver.select(initial, &first, Pins);
    wait(|| {
        matches!(
            driver.inspect_control(initial, PAGE).outcome,
            Outcome::Selected { .. }
        )
        .then_some(())
    });
    driver
        .call(move |owner| {
            owner
                .lifetime
                .access(binding)
                .expect("live")
                .native
                .submit_piece(0, b"a")
        })
        .expect("owner")
        .expect("initial piece");
    settled();
    assert_eq!(driver.have(binding, 0), Ok(true));
    let pause = action(2, ActionKind::Pause);
    driver.control(pause, PAGE);
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    assert!(settled().paused);
    let next = first.for_recheck(first.key()).expect("recheck");
    let change = action(3, ActionKind::Select(next.key()));
    assert_eq!(driver.select(change, &next, Pins).outcome, Outcome::Unknown);
    let error = wait(|| {
        driver
            .call(|owner| owner.control.settled().err())
            .expect("control")
    });
    assert_eq!(error, DriverError::Storage(fault.cause()));
    if matches!(fault, Fault::Read | Fault::Write | Fault::Close) {
        assert_eq!(driver.pump(binding), Err(error));
    }
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    (driver, change)
}

fn stop(driver: &Libtorrent<Writer>, change: Action) -> Outcome {
    let stop = Action {
        id: NonZeroU64::new(4).expect("stop"),
        kind: ActionKind::Stop,
        ..change
    };
    driver.control(stop, PAGE);
    wait(|| (driver.pump(change.binding) == Err(DriverError::Closed)).then_some(()));
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    driver.inspect_control(stop, PAGE).outcome
}

#[test]
fn a_denied_recheck_write_allows_a_separate_stop_to_seal_only_the_installed_children() {
    sealed_stop(Fault::Write);
}

#[test]
fn a_denied_recheck_read_allows_the_same_writer_to_stop() {
    sealed_stop(Fault::Read);
}

fn sealed_stop(fault: Fault) {
    let (driver, change) = interrupt(fault);
    let receipt = stop(&driver, change);
    let joined = driver.close();
    let Outcome::Stopping {
        total,
        offset,
        children,
    } = receipt
    else {
        panic!("verified writer closure lost its stop page: {receipt:?}, join: {joined:?}");
    };
    assert_eq!((total, offset, children.len()), (3, 0, 3));
    assert!(
        children
            .iter()
            .all(|child| child.stopped && child.closed && child.detached)
    );
    assert_eq!(joined, Ok(()));
}

#[test]
fn closing_without_a_stop_keeps_the_original_ticket_failure() {
    let (driver, _) = interrupt(Fault::Write);
    assert_eq!(
        driver.close(),
        Err(DriverError::Storage(StoreFailure::Unauthorized))
    );
}

#[test]
fn uncertain_writes_and_failed_sync_or_close_cannot_seal_a_stop() {
    for fault in [Fault::UncertainWrite, Fault::Sync, Fault::Close] {
        let (driver, change) = interrupt(fault);
        assert_eq!(stop(&driver, change), Outcome::Unknown, "{fault:?}");
        let cause = if fault == Fault::Close {
            StoreFailure::OutcomeUnknown
        } else {
            fault.cause()
        };
        assert_eq!(driver.close(), Err(DriverError::Storage(cause)));
    }
}
