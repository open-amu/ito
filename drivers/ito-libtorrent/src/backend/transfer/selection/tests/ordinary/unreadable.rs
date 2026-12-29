//! A later successful audit cannot explain what interrupted a native hash.
//! Keep the evidence for the affected execution through unsealed closure.

use super::*;

#[test]
fn a_failed_hash_read_checks_the_pins_before_the_first_host_audit() {
    let (driver, pause, gate, first) = submit(Fault::ShortRead);
    let error = DriverError::Storage(StoreFailure::Unavailable);
    assert_eq!(first, error);
    assert_eq!(driver.pump(pause.binding), Err(error));
    assert_eq!(gate.denials(), 2);
    assert_eq!(gate.audits(), 2);
    assert_eq!(driver.interrupted_transfer(pause.binding), Ok(true));
    close_interrupted(driver, pause.binding, pause.history, true);
}

#[test]
fn an_unverifiable_group_cannot_prove_a_bad_read_when_the_files_return() {
    for (fault, audit) in [
        (
            Fault::Ticket(Ticket::Read(0), StoreFailure::Unavailable),
            StoreFailure::Unavailable,
        ),
        // The contributing read failed, but another member now has a different identity.
        (Fault::DeniedDuringAudit, StoreFailure::Unauthorized),
    ] {
        let (driver, pause, gate, first) = submit(fault);
        assert_eq!(first, DriverError::Storage(StoreFailure::Unavailable));
        assert!(gate.audits() > 0);
        assert_eq!(
            driver.interrupted_transfer(pause.binding),
            Err(DriverError::Storage(audit))
        );
        gate.release();
        assert_eq!(driver.interrupted_transfer(pause.binding), Ok(true));
        close_interrupted(driver, pause.binding, pause.history, false);
        assert_eq!((gate.denials(), gate.restored()), (1, 0));
    }
}

#[test]
fn a_busy_read_or_a_failed_write_on_intact_pins_does_not_count_as_unreadable() {
    for fault in [
        Fault::IntactPins(Ticket::Read(0), StoreFailure::Busy),
        Fault::IntactPins(Ticket::Write, StoreFailure::Unavailable),
    ] {
        let (driver, pause, gate, first) = submit(fault);
        assert_eq!(first, DriverError::Storage(StoreFailure::Unavailable));
        assert_eq!(driver.interrupted_transfer(pause.binding), Ok(true));
        close_interrupted(driver, pause.binding, pause.history, false);
        assert_eq!((gate.denials(), gate.restored()), (1, 0));
    }
}

#[test]
fn shutdown_sees_a_failed_hash_read_even_before_the_next_observation() {
    let gate = Arc::new(Gate::new(1));
    let writer = Writer::new(Fault::ShortRead, Arc::from(&b"a"[..]), Arc::clone(&gate));
    let (driver, pause, _) = selected(writer, SINGLE_BYTE);
    let binding = pause.binding;
    driver
        .call(move |owner| {
            let live = owner.lifetime.access(binding).expect("live");
            live.native.submit_piece(0, b"a").expect("piece");
        })
        .expect("owner");
    // The disk watcher drains the ticket without a host pump.
    wait(|| (gate.denials() > 0).then_some(()));
    close_interrupted(driver, pause.binding, pause.history, true);
    assert!(gate.audits() > 0);
}

#[test]
fn a_volume_returning_during_the_audit_does_not_spend_a_damage_retry() {
    let (driver, pause, gate, first) = submit(Fault::RestoredDuringAudit);
    assert_eq!(first, DriverError::Storage(StoreFailure::Unavailable));
    assert_eq!(driver.interrupted_transfer(pause.binding), Ok(true));
    close_interrupted(driver, pause.binding, pause.history, false);
    assert_eq!((gate.denials(), gate.restored()), (1, 1));
}

#[test]
fn another_member_displaced_during_the_fresh_read_prevents_a_damage_report() {
    let (driver, pause, gate, first) = submit(Fault::DisplacedDuringRetry);
    assert_eq!(first, DriverError::Storage(StoreFailure::Unavailable));
    let audit = driver.interrupted_transfer(pause.binding);
    gate.release();
    close_interrupted(driver, pause.binding, pause.history, false);
    assert_eq!(audit, Err(DriverError::Storage(StoreFailure::Unauthorized)));
    assert_eq!((gate.denials(), gate.restored()), (2, 0));
}
