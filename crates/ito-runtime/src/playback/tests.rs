//! Reader leases, window generations and shared piece requests have
//! separate lifetimes. Exhaustion in one must never revive an old ticket.

use super::*;

#[test]
fn the_last_serial_is_issued_once_and_exhaustion_is_permanent() {
    let counter = AtomicU64::new(u64::MAX - 1);
    assert_eq!(issue_serial(&counter), Some(u64::MAX));
    assert_eq!(issue_serial(&counter), None);
    assert_eq!(issue_serial(&counter), None);
    assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
}

#[test]
fn two_readers_can_begin_at_the_same_generation_without_sharing_tickets() {
    let first = ReaderId::issue().expect("first reader");
    let second = ReaderId::issue().expect("second reader");
    let initial = ReadTicket::issue(first, None).expect("first window");
    let independent = ReadTicket::issue(second, None).expect("independent window");
    assert_ne!(initial, independent);
    assert_eq!(initial.window_generation, independent.window_generation);
    let replacement = ReadTicket::issue(first, Some(initial.window_generation)).expect("seek");
    assert_ne!(initial, replacement);
    assert_eq!(replacement.reader, initial.reader);
    assert_eq!(
        ReadTicket::issue(first, Some(WindowGeneration(NonZeroU64::MAX))),
        Err(StoreFailure::OutOfRange)
    );
}
