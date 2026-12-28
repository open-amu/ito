//! An issued pause keeps its original flush until the writer can
//! verify the lease. Inspection cannot resend that pause.

use super::*;

fn hold_flush(fault: Fault) {
    let (driver, pause, _, gate) = verified(fault, SINGLE_BYTE, b"a");
    gate.hold_pause();
    assert_eq!(driver.control(pause, PAGE).outcome, Outcome::Unknown);
    wait(|| {
        assert_eq!(
            driver.inspect_control(pause, PAGE).outcome,
            Outcome::Unknown
        );
        (gate.denials() > 0).then_some(())
    });
    let expected = match fault {
        Fault::Ticket(_, StoreFailure::OutputFull) => {
            DriverError::Storage(StoreFailure::OutputFull)
        }
        _ => DriverError::Pending,
    };
    assert_eq!(driver.pump(pause.binding), Err(expected));
    assert_eq!(
        driver.inspect_control(pause, PAGE).outcome,
        Outcome::Unknown
    );
    assert_eq!(gate.restored(), 0);
    gate.release();
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    assert_eq!(gate.restored(), 1);
    assert!(driver.pump(pause.binding).expect("paused").paused);
    assert_eq!(driver.have(pause.binding, 0), Ok(true));
    let stop = request_stop(&driver, pause);
    assert_sealed_stop(driver, pause, stop, 2);
}

#[test]
fn a_busy_flush_keeps_the_original_pause_until_inspection_can_confirm_it() {
    hold_flush(Fault::Ticket(Ticket::Flush, StoreFailure::Busy));
}

#[test]
fn a_foreign_root_leaves_pause_unanswered_until_the_original_lease_returns() {
    hold_flush(Fault::ForeignRoot(Ticket::Flush));
}

#[test]
fn an_issued_pause_can_finish_its_original_sync_after_freeing_space() {
    hold_flush(Fault::Ticket(Ticket::Flush, StoreFailure::OutputFull));
}
