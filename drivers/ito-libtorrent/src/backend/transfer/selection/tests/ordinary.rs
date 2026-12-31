//! A failed ordinary request ends the disk worker. Only the same
//! binding can audit its pins and confirm retirement without a seal.

mod unreadable;

use super::*;
use ito_ports::shutdown::ShutdownDriver;

fn retire(
    driver: Libtorrent<Writer>,
    binding: Binding,
    history: History,
    gate: &Gate,
    first: DriverError,
    fault: Fault,
) {
    let (cause, audit) = match fault {
        Fault::Ticket(_, StoreFailure::Unauthorized) => {
            (StoreFailure::Unauthorized, StoreFailure::Unauthorized)
        }
        Fault::LeaseDuringSync(_, cause) => (StoreFailure::Unavailable, cause),
        Fault::Ticket(_, StoreFailure::OutputFull) => {
            (StoreFailure::OutputFull, StoreFailure::OutputFull)
        }
        Fault::Ticket(_, StoreFailure::Busy | StoreFailure::Unavailable)
        | Fault::ForeignRoot(_) => (StoreFailure::Unavailable, fault.cause()),
        _ => panic!("unexpected retirement for {fault:?}"),
    };
    let interrupted = DriverError::Storage(cause);
    assert_eq!(
        (first, driver.pump(binding).expect_err("second observation")),
        (interrupted, interrupted)
    );
    assert_eq!(
        driver.interrupted_transfer(binding),
        Err(DriverError::Storage(audit))
    );
    assert_eq!(gate.denials(), 1);
    gate.release();
    assert_eq!(driver.interrupted_transfer(binding), Ok(true));
    assert_eq!(driver.pump(binding), Err(interrupted));
    close_interrupted(driver, binding, history, false);
    assert_eq!((gate.denials(), gate.restored()), (1, 0));
}

fn close_interrupted(
    driver: Libtorrent<Writer>,
    binding: Binding,
    history: History,
    unreadable: bool,
) {
    let execution = binding.attempt.execution;
    assert!(!driver.unreadable_at_close(execution));
    // A successful audit cannot restart a worker or certify a pause.
    let pause = wait(|| driver.pause_for_shutdown(history, binding).err());
    assert_eq!(pause, StoreFailure::Unauthorized);
    assert_eq!(driver.unreadable_at_close(execution), unreadable);
    assert_eq!(
        driver.close_writer(history, binding),
        Err(StoreFailure::Unauthorized)
    );
    let stopped = wait(|| {
        let reply = driver.retire_unsealed(history, binding);
        (reply != Err(StoreFailure::Busy)).then_some(reply)
    });
    assert_eq!(stopped, Ok(binding));
    assert_eq!(driver.retire_unsealed(history, binding), stopped);
    assert_eq!(driver.unreadable_at_close(execution), unreadable);
    let mut foreign = [execution; 4];
    foreign[0].task = TaskId::new(2).expect("other task");
    foreign[1].id = ExecutionId::new(2).expect("other execution");
    foreign[2].generation = Generation::new(2).expect("next generation");
    foreign[3].session.epoch = InstanceEpoch::new(2).expect("next session");
    for other in foreign {
        assert!(!driver.unreadable_at_close(other));
    }
    assert_eq!(driver.close(), Ok(()));
}

fn initial(fault: Fault) {
    let gate = Arc::new(Gate::new(0));
    let writer = Writer::new(fault, Arc::from(&b"a"[..]), Arc::clone(&gate));
    let (driver, binding, history) = bound(writer, SINGLE_BYTE);
    // Let the owner drain the initial flush before any host observation.
    wait(|| (gate.denials() > 0).then_some(()));
    let first = driver.pump(binding).expect_err("first flush");
    retire(driver, binding, history, &gate, first, fault);
}

fn submit(fault: Fault) -> (Libtorrent<Writer>, Action, Arc<Gate>, DriverError) {
    let gate = Arc::new(Gate::new(1));
    let writer = Writer::new(fault, Arc::from(&b"a"[..]), Arc::clone(&gate));
    let (driver, pause, _) = selected(writer, SINGLE_BYTE);
    let binding = pause.binding;
    // Keep the owner's turn across submission and service. A synchronous
    // observer must get the same error as a later poll after a drain.
    let first = driver
        .call(move |owner| {
            let live = owner.lifetime.access(binding).expect("live");
            live.native.submit_piece(0, b"a").expect("piece");
            wait(|| live.pump().err())
        })
        .expect("owner");
    (driver, pause, gate, first)
}

fn running(fault: Fault) {
    let (driver, pause, gate, first) = submit(fault);
    retire(driver, pause.binding, pause.history, &gate, first, fault);
}

#[test]
fn repeated_swarm_observations_preserve_the_failed_disk_ticket_until_retirement() {
    for cause in [
        StoreFailure::Unauthorized,
        StoreFailure::OutputFull,
        StoreFailure::Unavailable,
    ] {
        let fault = Fault::Ticket(Ticket::Write, cause);
        let (driver, pause, gate, first) = submit(fault);
        assert_eq!(first, DriverError::Storage(cause));
        for _ in 0..2 {
            assert_eq!(driver.swarm(pause.binding).expect_err("failed disk"), first);
        }
        retire(driver, pause.binding, pause.history, &gate, first, fault);
    }
}

#[test]
fn a_busy_first_flush_keeps_the_unselected_writer_for_retirement() {
    initial(Fault::Ticket(Ticket::Flush, StoreFailure::Busy));
}

#[test]
fn a_full_first_flush_preserves_the_cause_until_unsealed_retirement() {
    initial(Fault::Ticket(Ticket::Flush, StoreFailure::OutputFull));
}

#[test]
fn an_output_full_write_keeps_the_failed_ticket_without_replaying_its_bytes() {
    running(Fault::Ticket(Ticket::Write, StoreFailure::OutputFull));
}

#[test]
fn a_full_checkpoint_flush_fences_further_writes_until_unsealed_retirement() {
    use ito_ports::checkpoint::CheckpointDriver;
    let fault = Fault::Ticket(Ticket::Checkpoint, StoreFailure::OutputFull);
    let (driver, pause, first, gate) = verified(fault, SINGLE_BYTE, b"a");
    gate.hold_pause();
    let result = driver.capture_running(pause.history, pause.binding, &first);
    let error = result.expect_err("full flush");
    retire(
        driver,
        pause.binding,
        pause.history,
        &gate,
        DriverError::Storage(error),
        fault,
    );
}

#[test]
fn a_full_final_flush_refuses_a_checkpoint_and_requires_unsealed_retirement() {
    use ito_ports::checkpoint::CheckpointDriver;
    let fault = Fault::Ticket(Ticket::Checkpoint, StoreFailure::OutputFull);
    let (driver, pause, first, gate) = verified(fault, SINGLE_BYTE, b"a");
    gate.hold_pause();
    let (history, binding) = (pause.history, pause.binding);
    wait(|| {
        driver
            .pause_for_shutdown(history, binding)
            .expect("pause")
            .then_some(())
    });
    assert_eq!(
        driver.capture(history, binding, &first, true).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        driver.close_writer(history, binding),
        Err(StoreFailure::Busy)
    );
    gate.release();
    wait(|| (driver.retire_unsealed(history, binding) == Ok(binding)).then_some(()));
    assert_eq!(driver.close(), Ok(()));
}

#[test]
fn a_foreign_root_during_the_first_flush_requires_the_original_writer_to_retire() {
    initial(Fault::ForeignRoot(Ticket::Flush));
}

#[test]
fn an_unavailable_first_flush_keeps_the_unselected_writer_for_retirement() {
    initial(Fault::Ticket(Ticket::Flush, StoreFailure::Unavailable));
}

#[test]
fn a_busy_read_can_retire_the_original_writer_after_an_audit() {
    running(Fault::Ticket(Ticket::Read(0), StoreFailure::Busy));
}

#[test]
fn a_busy_write_can_retire_the_original_writer_without_repeating_the_write() {
    running(Fault::Ticket(Ticket::Write, StoreFailure::Busy));
}

#[test]
fn a_foreign_root_during_a_read_keeps_the_failed_worker_visible_until_retirement() {
    running(Fault::ForeignRoot(Ticket::Read(0)));
}

#[test]
fn a_foreign_root_during_a_write_keeps_the_failed_worker_visible_until_retirement() {
    running(Fault::ForeignRoot(Ticket::Write));
}

#[test]
fn an_unavailable_read_or_write_still_requires_retirement_after_the_root_returns() {
    for ticket in [Ticket::Read(0), Ticket::Write] {
        running(Fault::Ticket(ticket, StoreFailure::Unavailable));
    }
}

#[test]
fn a_busy_lease_check_after_a_denied_write_cannot_hide_the_failed_worker() {
    running(Fault::LeaseDuringSync(Ticket::Write, StoreFailure::Busy));
}

#[test]
fn a_denied_member_with_a_verified_lease_still_reports_unauthorized() {
    running(Fault::Ticket(Ticket::Write, StoreFailure::Unauthorized));
}

#[test]
fn an_uncertain_write_or_sync_cannot_authorize_automatic_handoff() {
    for fault in [
        Fault::Ticket(Ticket::Write, StoreFailure::OutcomeUnknown),
        Fault::Sync,
    ] {
        let (driver, pause, gate, first) = submit(fault);
        assert_eq!(first, DriverError::Storage(StoreFailure::OutcomeUnknown));
        assert_eq!(driver.interrupted_transfer(pause.binding), Ok(false));
        assert!(!driver.unreadable_at_close(pause.binding.attempt.execution));
        assert_eq!(
            driver.retire_unsealed(pause.history, pause.binding),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(driver.close(), Ok(()));
        assert_eq!((gate.denials(), gate.restored()), (1, 0));
    }
}

#[test]
fn shutdown_cannot_retire_a_drained_write_with_an_uncertain_sync() {
    for swarm_first in [false, true] {
        uncertain_sync(swarm_first);
    }
}

fn uncertain_sync(swarm_first: bool) {
    let gate = Arc::new(Gate::new(1));
    let writer = Writer::new(Fault::Sync, Arc::from(&b"a"[..]), Arc::clone(&gate));
    let (driver, pause, _) = selected(writer, SINGLE_BYTE);
    let binding = pause.binding;
    let history = pause.history;
    // The owner drains the denial before the host asks to shut down.
    // A swarm sample cannot consume the result of the failed sync.
    driver
        .call(move |owner| {
            let live = owner.lifetime.access(binding).expect("live");
            live.native.submit_piece(0, b"a").expect("piece");
        })
        .expect("owner");
    wait(|| (gate.denials() > 0).then_some(()));
    assert_eq!(driver.interrupted_transfer(binding), Ok(false));
    if swarm_first {
        assert_eq!(
            driver.swarm(binding).expect_err("failed disk"),
            DriverError::Native
        );
    }
    let reason = wait(|| driver.pause_for_shutdown(history, binding).err());
    let retired = wait(|| {
        let reply = driver.retire_unsealed(history, binding);
        (reply != Err(StoreFailure::Busy)).then_some(reply)
    });
    let closed = driver.close_writer(history, binding);
    assert_eq!(driver.close(), Ok(()));
    let unknown = StoreFailure::OutcomeUnknown;
    assert_eq!((reason, retired), (unknown, Err(unknown)));
    assert_eq!(closed, Err(unknown));
    assert_eq!((gate.denials(), gate.restored()), (1, 0));
}
