//! An active stop queue cannot force an audit on every inspection.

use super::*;

#[test]
fn a_pending_audit_backs_off_to_one_second_and_stops_after_closure() {
    let start = Instant::now();
    let mut audit = Audit::new(
        Ok((3, GroupClosure::Pending(0))),
        Duration::from_millis(10),
        start,
    );
    let mut attempts = Vec::new();
    for ms in 0..=4_000 {
        audit.poll(start + Duration::from_millis(ms), |writer| {
            assert_eq!(writer, attempts.len());
            attempts.push(ms);
            Ok(if ms < 2_000 {
                GroupClosure::Pending(writer + 1)
            } else {
                GroupClosure::Closed(ClosedGroup::Verified)
            })
        });
    }
    assert_eq!(attempts, [10, 30, 70, 150, 310, 630, 1270, 2270]);
    assert!(matches!(audit, Audit::Done(Ok((3, ClosedGroup::Verified)))));
}
