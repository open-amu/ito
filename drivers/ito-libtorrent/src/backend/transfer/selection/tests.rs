//! A denied native ticket can outlive a granted change. Only a fresh
//! stop may collect closure evidence, never inspection of that change.

mod ordinary;
mod pause;
mod preferences;
mod restart;
mod retry;
mod writer;

use super::super::Libtorrent;
use super::*;
use ito_domain::{
    Attempt, Binding, CreateAttempt, Download, Execution, ExecutionId, FileId, Generation,
    InstanceEpoch, InstanceId, ManifestId, OutputId, Session, SourceId, TaskId,
};
use ito_ports::{
    control::{Action, ActionKind, ControlDriver, Outcome, SelectionDriver, StopPageRequest},
    delivery::CreateEvidence,
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
use std::{num::NonZeroU64, sync::Arc, time::Duration};
use writer::{Fault, Gate, Pins, Ticket, Writer};

const SINGLE_BYTE: &[u8] = b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:\
    \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";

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

fn bound(writer: Writer, metadata: &[u8]) -> (Libtorrent<Writer>, Binding, History) {
    bind(writer, |session, history, download, manifest| {
        Libtorrent::new(session, history, download, manifest, metadata.to_vec(), 64)
    })
}

fn bind(
    writer: Writer,
    register: impl Fn(Session, History, Download, ManifestId) -> Result<Libtorrent<Writer>>,
) -> (Libtorrent<Writer>, Binding, History) {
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
    // The test binary can run more cases than there are native slots.
    let driver = wait(|| match register(session, history, download, manifest) {
        Ok(driver) => Some(driver),
        Err(DriverError::Pending) => None,
        Err(error) => panic!("registration failed: {error:?}"),
    });
    let CreateEvidence::Bound(binding) = driver
        .call(move |owner| owner.lifetime.bind(attempt, download, Some(0), writer))
        .expect("dispatch")
    else {
        panic!("missing binding");
    };
    driver.shutdown.bind(binding);
    (driver, binding, history)
}

fn selected(writer: Writer, metadata: &[u8]) -> (Libtorrent<Writer>, Action, Selection) {
    select_first(bound(writer, metadata))
}

fn select_first(
    (driver, binding, history): (Libtorrent<Writer>, Binding, History),
) -> (Libtorrent<Writer>, Action, Selection) {
    let action = |number, kind| Action {
        history,
        binding,
        id: NonZeroU64::new(number).expect("action"),
        kind,
        legacy_stop_attempt: None,
    };
    let layout = settled(&driver, binding);
    let first = Selection::new(
        &layout,
        layout.manifest_id(),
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
    (driver, action(2, ActionKind::Pause), first)
}

fn settled(driver: &Libtorrent<Writer>, binding: Binding) -> ito_domain::FileManifest {
    wait(|| {
        let observation = driver.pump(binding).expect("pump");
        (observation.checked && observation.idle).then_some(observation.manifest)
    })
}

fn verified(
    fault: Fault,
    metadata: &[u8],
    piece: &[u8],
) -> (Libtorrent<Writer>, Action, Selection, Arc<Gate>) {
    let piece: Arc<[u8]> = Arc::from(piece);
    let gate = Arc::new(Gate::new(2));
    let writer = Writer::new(fault, Arc::clone(&piece), Arc::clone(&gate));
    let (driver, pause, first) = selected(writer, metadata);
    let binding = pause.binding;
    driver
        .call(move |owner| {
            owner
                .lifetime
                .access(binding)
                .expect("live")
                .native
                .submit_piece(0, &piece)
        })
        .expect("owner")
        .expect("initial piece");
    settled(&driver, binding);
    assert_eq!(driver.have(binding, 0), Ok(true));
    (driver, pause, first, gate)
}

fn recheck(fault: Fault, metadata: &[u8], piece: &[u8]) -> (Libtorrent<Writer>, Action, Arc<Gate>) {
    let (driver, pause, first, gate) = verified(fault, metadata, piece);
    driver.control(pause, PAGE);
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    assert!(driver.pump(pause.binding).expect("paused").paused);
    let next = first.for_recheck(first.key()).expect("recheck");
    let change = Action {
        id: NonZeroU64::new(3).expect("action"),
        kind: ActionKind::Select(next.key()),
        ..pause
    };
    assert_eq!(driver.select(change, &next, Pins).outcome, Outcome::Unknown);
    (driver, change, gate)
}

fn interrupt(fault: Fault) -> (Libtorrent<Writer>, Action) {
    interrupt_piece(fault, SINGLE_BYTE, b"a")
}

fn settled_control(driver: &Libtorrent<Writer>) -> Result<bool> {
    wait(|| {
        let result = driver
            .call(|owner| owner.control.settled())
            .expect("control");
        (result != Ok(false)).then_some(result)
    })
}

fn interrupt_piece(fault: Fault, metadata: &[u8], piece: &[u8]) -> (Libtorrent<Writer>, Action) {
    let (driver, change, gate) = recheck(fault, metadata, piece);
    let error = settled_control(&driver).expect_err("terminal ticket failure");
    let expected = if fault == Fault::Sync {
        StoreFailure::OutcomeUnknown
    } else {
        fault.cause()
    };
    assert_eq!(error, DriverError::Storage(expected));
    if fault.cause() == StoreFailure::OutcomeUnknown {
        assert_eq!(gate.denials(), 1);
    } else if fault == Fault::ShortRead {
        assert_eq!((gate.denials(), gate.audits()), (2, 2));
    } else {
        // The choice shares seven retries across all its native data tickets.
        assert_eq!(gate.denials(), 8);
        if fault != Fault::Sync {
            assert_eq!(driver.pump(change.binding), Err(error));
        }
    }
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    (driver, change)
}

fn request_stop(driver: &Libtorrent<Writer>, change: Action) -> Action {
    let stop = Action {
        id: NonZeroU64::new(4).expect("stop"),
        kind: ActionKind::Stop,
        ..change
    };
    driver.control(stop, PAGE);
    stop
}

fn stop_receipt(driver: &Libtorrent<Writer>, change: Action, stop: Action) -> Outcome {
    assert_eq!(driver.pump(change.binding), Err(DriverError::Closed));
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    driver.inspect_control(stop, PAGE).outcome
}

#[test]
fn a_denied_recheck_write_allows_a_separate_stop_to_seal_only_the_installed_children() {
    sealed_stop(Ticket::Write);
}

#[test]
fn a_denied_recheck_read_allows_the_same_writer_to_stop() {
    sealed_stop(Ticket::Read(0));
}

fn sealed_stop(ticket: Ticket) {
    let (driver, change) = interrupt(Fault::Ticket(ticket, StoreFailure::Unauthorized));
    assert_sealed(driver, change);
}

fn assert_sealed(driver: Libtorrent<Writer>, change: Action) {
    let stop = request_stop(&driver, change);
    assert_sealed_stop(driver, change, stop, 3);
}

fn assert_sealed_stop(driver: Libtorrent<Writer>, change: Action, stop: Action, expected: usize) {
    // A retired native session can still be waiting for its final audit.
    assert_eq!(settled_control(&driver), Ok(true));
    let receipt = stop_receipt(&driver, change, stop);
    let joined = driver.close();
    let Outcome::Stopping {
        total,
        offset,
        children,
    } = receipt
    else {
        panic!("verified writer closure lost its stop page: {receipt:?}, join: {joined:?}");
    };
    assert_eq!((total, offset, children.len()), (expected, 0, expected));
    assert!(
        children
            .iter()
            .all(|child| child.stopped && child.closed && child.detached)
    );
    assert_eq!(joined, Ok(()));
}

fn assert_unsealed(driver: Libtorrent<Writer>, change: Action, cause: StoreFailure) {
    let stop = request_stop(&driver, change);
    assert_eq!(settled_control(&driver), Err(DriverError::Storage(cause)));
    assert_eq!(stop_receipt(&driver, change, stop), Outcome::Unknown);
    assert_eq!(driver.close(), Err(DriverError::Storage(cause)));
}

#[test]
fn closing_without_a_stop_keeps_the_original_ticket_failure() {
    let (driver, _) = interrupt(Fault::Ticket(Ticket::Write, StoreFailure::Unauthorized));
    assert_eq!(
        driver.close(),
        Err(DriverError::Storage(StoreFailure::Unauthorized))
    );
}

#[test]
fn uncertain_native_writes_and_flushes_are_never_retried_or_sealed() {
    for ticket in [Ticket::Write, Ticket::Flush] {
        let fault = Fault::Ticket(ticket, StoreFailure::OutcomeUnknown);
        let (driver, change) = interrupt(fault);
        assert_unsealed(driver, change, fault.cause());
    }
}

#[test]
fn failed_sync_or_close_after_a_denied_write_cannot_seal_a_stop() {
    for fault in [Fault::Sync, Fault::Close] {
        let (driver, change) = interrupt(fault);
        assert_unsealed(driver, change, StoreFailure::OutcomeUnknown);
    }
}
