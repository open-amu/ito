//! Open the path again only after the writer refused a native ticket.

use super::*;

// SHA-1 of four MiB of 'x'.
const LARGEST_PIECE: &[u8] =
    b"d4:infod6:lengthi4194304e4:name1:x12:piece lengthi4194304e6:pieces20:\
    \x49\x39\x39\x6e\x7e\x72\x1a\x45\xdc\x0d\x15\x28\xce\x33\x64\x83\xa3\x77\x4e\xa1ee";

fn recover(ticket: Ticket, cause: StoreFailure, metadata: &[u8], piece: &[u8]) {
    let (driver, change, gate) = recheck(Fault::Ticket(ticket, cause), metadata, piece);
    wait(|| (gate.denials() > 0).then_some(()));
    restore(driver, change, &gate, ticket, cause);
}

fn restore(
    driver: Libtorrent<Writer>,
    change: Action,
    gate: &Gate,
    ticket: Ticket,
    cause: StoreFailure,
) {
    assert_eq!(driver.call(|owner| owner.control.settled()), Ok(Ok(false)));
    assert_eq!(driver.pump(change.binding), Err(DriverError::Pending));
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    if matches!(ticket, Ticket::Read(_) | Ticket::Write) {
        assert_eq!(driver.have(change.binding, 0), Ok(false));
    }
    gate.release();
    assert_recovered(driver, change, gate, ticket, cause);
}

fn assert_recovered(
    driver: Libtorrent<Writer>,
    change: Action,
    gate: &Gate,
    ticket: Ticket,
    cause: StoreFailure,
) {
    assert_eq!(
        settled_control(&driver),
        Ok(true),
        "{ticket:?} after {cause:?}"
    );
    assert_eq!(gate.restored(), 1);
    if matches!(ticket, Ticket::Read(_)) && cause == StoreFailure::Unavailable {
        assert!(gate.audits() > 0);
    }
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Selected {
            enabled: vec![true]
        }
    );
    assert_eq!(driver.have(change.binding, 0), Ok(true));
    assert!(driver.pump(change.binding).expect("settled").paused);
    assert_sealed(driver, change);
}

#[test]
fn an_unavailable_native_read_resumes_verification_before_stop() {
    recover(
        Ticket::Read(0),
        StoreFailure::Unavailable,
        SINGLE_BYTE,
        b"a",
    );
}

#[test]
fn a_root_restored_during_the_audit_allows_a_fresh_native_read() {
    let (driver, change, gate) = recheck(Fault::RestoredDuringAudit, SINGLE_BYTE, b"a");
    assert_recovered(
        driver,
        change,
        &gate,
        Ticket::Read(0),
        StoreFailure::Unavailable,
    );
    assert_eq!((gate.denials(), gate.audits()), (1, 1));
}

#[test]
fn a_root_returning_with_a_link_during_the_audit_keeps_the_same_native_read() {
    let (driver, change, gate) = recheck(Fault::DeniedDuringAudit, SINGLE_BYTE, b"a");
    // Let the next read see the extra link before removing it.
    wait(|| {
        let control = driver.call(|owner| owner.control.settled()).expect("owner");
        assert_eq!(control, Ok(false));
        (gate.denials() >= 2).then_some(())
    });
    gate.release();
    assert_recovered(
        driver,
        change,
        &gate,
        Ticket::Read(0),
        StoreFailure::Unavailable,
    );
    assert_eq!(gate.audits(), 1);
}

#[test]
fn repeated_short_native_reads_with_healthy_pins_fail_instead_of_waiting() {
    let (driver, change) = interrupt(Fault::ShortRead);
    assert_unsealed(driver, change, StoreFailure::Unavailable);
}

#[test]
fn an_unavailable_native_write_resumes_verification_before_stop() {
    recover(Ticket::Write, StoreFailure::Unavailable, SINGLE_BYTE, b"a");
}

#[test]
fn an_unavailable_native_flush_resumes_verification_before_stop() {
    recover(Ticket::Flush, StoreFailure::Unavailable, SINGLE_BYTE, b"a");
}

#[test]
fn a_busy_native_read_resumes_verification_before_stop() {
    recover(Ticket::Read(0), StoreFailure::Busy, SINGLE_BYTE, b"a");
}

#[test]
fn a_busy_native_write_resumes_verification_before_stop() {
    recover(Ticket::Write, StoreFailure::Busy, SINGLE_BYTE, b"a");
}

#[test]
fn a_busy_native_flush_resumes_verification_before_stop() {
    recover(Ticket::Flush, StoreFailure::Busy, SINGLE_BYTE, b"a");
}

#[test]
fn restored_paths_allow_denied_native_reads_and_writes_to_finish() {
    for ticket in [Ticket::Read(0), Ticket::Write] {
        recover(ticket, StoreFailure::Unauthorized, SINGLE_BYTE, b"a");
    }
}

fn restore_root(ticket: Ticket) {
    let fault = Fault::ForeignRoot(ticket);
    let (driver, change, gate) = recheck(fault, SINGLE_BYTE, b"a");
    // The eighth denial would end a member's seven retries. No such
    // allowance can be spent until the original lease checks out.
    wait(|| (gate.denials() >= 8).then_some(()));
    restore(driver, change, &gate, ticket, fault.cause());
}

#[test]
fn a_foreign_root_cannot_exhaust_the_native_read_retries() {
    restore_root(Ticket::Read(0));
}

#[test]
fn a_foreign_root_cannot_exhaust_the_native_write_retries() {
    restore_root(Ticket::Write);
}

#[test]
fn a_full_exchange_sync_keeps_both_groups_until_the_original_selection_can_finish() {
    let fault = Fault::Ticket(Ticket::Exchange, StoreFailure::OutputFull);
    let (driver, change, gate) = recheck(fault, SINGLE_BYTE, b"a");
    wait(|| (gate.denials() > 0).then_some(()));
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    assert_eq!(
        driver.pump(change.binding),
        Err(DriverError::Storage(StoreFailure::OutputFull))
    );
    assert_eq!(driver.interrupted_transfer(change.binding), Ok(false));
    gate.release();
    assert_recovered(
        driver,
        change,
        &gate,
        Ticket::Exchange,
        StoreFailure::OutputFull,
    );
}

#[test]
fn a_full_installed_write_keeps_the_selection_unknown_but_allows_an_independent_stop() {
    let fault = Fault::Ticket(Ticket::Write, StoreFailure::OutputFull);
    let (driver, change, gate) = recheck(fault, SINGLE_BYTE, b"a");
    let reason = DriverError::Storage(StoreFailure::OutputFull);
    assert_eq!(settled_control(&driver), Err(reason));
    assert_eq!(driver.pump(change.binding), Err(reason));
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    gate.release();
    assert_sealed(driver, change);
    assert_eq!((gate.denials(), gate.restored()), (1, 0));
}

#[test]
fn a_full_recheck_flush_resumes_only_the_pending_sync_before_verification_finishes() {
    let ticket = Ticket::Flush;
    let cause = StoreFailure::OutputFull;
    let (driver, change, gate) = recheck(Fault::Ticket(ticket, cause), SINGLE_BYTE, b"a");
    wait(|| (gate.denials() > 0).then_some(()));
    assert_eq!(driver.call(|owner| owner.control.settled()), Ok(Ok(false)));
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    gate.release();
    assert_recovered(driver, change, &gate, ticket, cause);
}

#[test]
fn a_native_flush_waits_for_the_original_root_before_verification_finishes() {
    let ticket = Ticket::Flush;
    let fault = Fault::ForeignRoot(ticket);
    let (driver, change, gate) = recheck(fault, SINGLE_BYTE, b"a");
    wait(|| (gate.denials() > 0).then_some(()));
    restore(driver, change, &gate, ticket, fault.cause());
}

#[test]
fn a_stop_cancels_the_native_ticket_but_waits_for_the_root_before_sealing() {
    cancel_during_verification(|ticket| Fault::Ticket(ticket, StoreFailure::Unavailable));
}

#[test]
fn a_stop_cancels_the_busy_ticket_but_waits_for_the_final_audit() {
    cancel_during_verification(|ticket| Fault::Ticket(ticket, StoreFailure::Busy));
}

#[test]
fn a_stop_cancels_the_ticket_but_cannot_seal_under_a_foreign_root() {
    cancel_during_verification(Fault::ForeignRoot);
}

#[test]
fn a_busy_lease_after_the_last_denied_write_can_only_delay_a_separate_stop() {
    stop_after_denial(Ticket::Write, StoreFailure::Busy);
}

#[test]
fn a_lost_root_after_the_last_denied_read_can_only_delay_a_separate_stop() {
    stop_after_denial(Ticket::Read(0), StoreFailure::Unavailable);
}

fn stop_after_denial(ticket: Ticket, cause: StoreFailure) {
    let fault = Fault::LeaseDuringSync(ticket, cause);
    let (driver, change, gate) = recheck(fault, SINGLE_BYTE, b"a");
    assert_eq!(
        settled_control(&driver),
        Err(DriverError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(gate.denials(), 8);
    assert_eq!(
        driver.interrupted_transfer(change.binding),
        Err(DriverError::Storage(cause))
    );
    // Only an independent stop can close the installed group. It still
    // has to wait for the lease and may never answer the earlier choice.
    let stop = request_stop(&driver, change);
    wait(|| gate.retiring().then_some(()));
    assert_eq!(driver.inspect_control(stop, PAGE).outcome, Outcome::Unknown);
    assert_eq!(
        driver.inspect_control(change, PAGE).outcome,
        Outcome::Unknown
    );
    gate.release();
    assert_sealed_stop(driver, change, stop, 3);
    assert_eq!((gate.denials(), gate.restored()), (8, 0));
}

fn cancel_during_verification(fault: impl Fn(Ticket) -> Fault) {
    for ticket in [Ticket::Read(0), Ticket::Write, Ticket::Flush] {
        let (driver, change, gate) = recheck(fault(ticket), SINGLE_BYTE, b"a");
        wait(|| (gate.denials() > 0).then_some(()));
        assert_eq!(driver.call(|owner| owner.control.settled()), Ok(Ok(false)));
        let stop = request_stop(&driver, change);
        wait(|| gate.retiring().then_some(()));
        assert_eq!(driver.inspect_control(stop, PAGE).outcome, Outcome::Unknown);
        gate.release();
        assert_sealed_stop(driver, change, stop, 3);
        assert_eq!(gate.restored(), 0);
    }
}

#[test]
fn restoring_the_root_between_native_reads_preserves_the_largest_piece() {
    // The native hash reads at most one MiB per ticket, so the
    // preceding read must already have completed.
    recover(
        Ticket::Read(1 << 20),
        StoreFailure::Unavailable,
        LARGEST_PIECE,
        &vec![b'x'; 4 << 20],
    );
}

#[test]
fn a_denied_write_and_the_following_read_share_one_budget_before_stop() {
    let (driver, change) =
        interrupt_piece(Fault::WriteThenRead, LARGEST_PIECE, &vec![b'x'; 4 << 20]);
    assert_sealed(driver, change);
}
