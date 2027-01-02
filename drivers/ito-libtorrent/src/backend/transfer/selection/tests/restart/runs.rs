//! A negative EOF verdict belongs to the audited run as a whole.

use super::*;
use std::sync::atomic::Ordering;

#[test]
fn a_short_run_audits_once_after_all_lengths_and_retries_from_its_start_on_failure() {
    let mut metadata =
        b"d4:infod6:lengthi49154e4:name1:a12:piece lengthi16384e6:pieces80:".to_vec();
    metadata.extend([1; 80]);
    metadata.extend_from_slice(b"ee");
    let gate = Arc::new(Gate::new(1));
    let writer = Writer::new(Fault::Empty, Arc::from([]), Arc::clone(&gate));
    let (driver, pause, choice) = selected(writer, &metadata);
    let (history, binding) = (pause.history, pause.binding);
    driver.control(pause, PAGE);
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    let request = RecheckScan {
        candidates: [true; 4].into(),
        start: 0,
        priority: None,
        budget: Duration::from_millis(10),
    };
    let check = || driver.recheck(history, binding, &choice, &request);
    let audits = gate.audits();
    assert_eq!(check(), Err(StoreFailure::Unavailable));
    assert_eq!(gate.audits() - audits, 1);
    assert_eq!(gate.lengths.load(Ordering::Acquire), 4);
    assert_eq!(
        driver.restart_cursor(history, binding, &choice),
        Ok(0.into())
    );
    gate.release();
    assert_eq!(
        check(),
        Ok(RecheckPage {
            next: 4,
            missing_bytes: 49154,
            stop: RecheckStop::Turn,
        })
    );
    assert_eq!(gate.audits() - audits, 2);
    assert_eq!(gate.lengths.load(Ordering::Acquire), 8);
    assert_eq!(gate.reads.load(Ordering::Acquire), 0);
    assert_eq!(gate.writes.load(Ordering::Acquire), 0);
    assert_eq!(
        driver.restart_cursor(history, binding, &choice),
        Ok(4.into())
    );
    driver.close().expect("release");
}
