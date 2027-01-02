//! A short file and a missing root can both refuse the initial copy.
//! Only a verified group can let the cursor skip unreadable bytes.

use super::*;
mod exits;
mod runs;

use ito_ports::checkpoint::{CheckpointDriver, RecheckPage, RecheckScan, RecheckStop};

const PENDING: RecheckPage = RecheckPage {
    next: 0,
    missing_bytes: 0,
    stop: RecheckStop::Pending,
};
const VERIFIED: RecheckPage = RecheckPage {
    next: 1,
    stop: RecheckStop::Turn,
    ..PENDING
};
const MISSING: RecheckPage = RecheckPage {
    missing_bytes: 1,
    ..VERIFIED
};

fn scan() -> RecheckScan {
    RecheckScan {
        candidates: [true].into(),
        start: 0,
        priority: None,
        budget: Duration::ZERO,
    }
}

fn paused(fault: Fault) -> (Libtorrent<Writer>, Action, Selection, Arc<Gate>) {
    let gate = Arc::new(Gate::new(1));
    let writer = Writer::new(fault, Arc::from(&b"a"[..]), Arc::clone(&gate));
    let (driver, pause, choice) = selected(writer, SINGLE_BYTE);
    driver.control(pause, PAGE);
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    assert!(driver.pump(pause.binding).expect("paused").paused);
    (driver, pause, choice, gate)
}

#[test]
fn a_failed_pin_audit_on_either_read_keeps_the_candidate_for_the_original_picker() {
    for (fault, cause, reads) in [
        (
            Fault::Ticket(Ticket::Read(0), StoreFailure::Unavailable),
            StoreFailure::Unavailable,
            1,
        ),
        (Fault::DeniedDuringAudit, StoreFailure::Unauthorized, 1),
        (Fault::DisplacedDuringRetry, StoreFailure::Unauthorized, 2),
    ] {
        let (driver, pause, choice, gate) = paused(fault);
        let (history, binding) = (pause.history, pause.binding);
        let check = || driver.recheck(history, binding, &choice, &scan());
        assert_eq!(check(), Err(cause), "{fault:?}");
        assert_eq!((gate.denials(), gate.audits()), (reads, reads));
        assert_eq!(
            driver.restart_cursor(history, binding, &choice),
            Ok(0.into())
        );
        assert_eq!(driver.have(binding, 0), Ok(false));
        gate.release();
        assert_eq!(check(), Ok(PENDING));
        settled(&driver, binding);
        assert_eq!(check(), Ok(VERIFIED));
        assert_eq!(driver.have(binding, 0), Ok(true));
        assert_eq!(
            driver.restart_cursor(history, binding, &choice),
            Ok(1.into())
        );
        driver.close().expect("close");
    }
}

#[test]
fn a_root_returning_during_the_audit_allows_one_fresh_copy_before_hashing() {
    let (driver, pause, choice, gate) = paused(Fault::RestoredDuringAudit);
    let check = || driver.recheck(pause.history, pause.binding, &choice, &scan());
    assert_eq!(check(), Ok(PENDING));
    settled(&driver, pause.binding);
    assert_eq!(check(), Ok(VERIFIED));
    assert_eq!(driver.have(pause.binding, 0), Ok(true));
    assert_eq!((gate.denials(), gate.audits()), (1, 1));
    driver.close().expect("close");
}

#[test]
fn two_short_reads_with_valid_pins_settle_missing_without_a_native_submission() {
    let (driver, pause, choice, gate) = paused(Fault::ShortRead);
    let check = || driver.recheck(pause.history, pause.binding, &choice, &scan());
    assert_eq!(check(), Ok(MISSING));
    gate.release();
    assert_eq!(check(), Ok(MISSING));
    assert_eq!((gate.denials(), gate.audits(), gate.restored()), (2, 2, 0));
    assert_eq!(driver.have(pause.binding, 0), Ok(false));
    assert_eq!(
        driver.restart_cursor(pause.history, pause.binding, &choice),
        Ok(1.into())
    );
    driver.close().expect("close");
}
