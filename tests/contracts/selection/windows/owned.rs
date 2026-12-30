//! The receiving thread may pause between taking a reply and delivering it.

use super::*;
use ito_runtime::playback::OwnedRangeStatus;

struct Closing;

impl ito_ports::shutdown::ShutdownParticipant for Closing {
    fn stop_reads(&self) -> Result<(), StoreFailure> {
        Ok(())
    }
    fn pause_drivers(&self) -> Result<(), StoreFailure> {
        Ok(())
    }
    fn finish(&self, _: Duration) -> Result<bool, StoreFailure> {
        Ok(false)
    }
}

#[test]
fn a_sealed_profile_refuses_an_already_queued_reply_before_its_lease_is_released() {
    use ito_runtime::shutdown::{Shutdown, ShutdownState};

    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("lease");
    let ticket = playback.seek(reader, 0, 3, deadline()).expect("window");
    assert!(matches!(
        playback.poll_owned(ticket),
        Ok(OwnedRangeStatus::Waiting(_))
    ));
    driver.reply(driver.requests.borrow()[0].0, b"abcd");
    let Ok(OwnedRangeStatus::Ready(bytes)) = playback.poll_owned(ticket) else {
        panic!("complete window");
    };
    let mut closing = Shutdown::new(&*t.host.store, t.host.history, &t.host.scheduler, &Closing);
    assert_eq!(closing.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    let mut output = [9; 3];
    assert_eq!(
        bytes.copy_to(&*t.host.store, &mut output),
        Err(StoreFailure::Closed.into())
    );
    assert_eq!(output, [9; 3]);
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    playback.close().expect("release remaining lease");
    assert_eq!(t.host.scheduler.usage().expect("closed").messages, 0);
}

#[test]
fn delivery_keeps_its_reservation_and_consumes_the_ticket_only_once() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("lease");
    let original = playback.lease_deadline(reader).expect("deadline");
    assert!(original > Instant::now());
    let ticket = playback.seek(reader, 1, 3, deadline()).expect("window");
    assert!(matches!(
        playback.poll_owned(ticket),
        Ok(OwnedRangeStatus::Waiting(_))
    ));
    driver.reply(driver.requests.borrow()[0].0, b"abcd");
    let Ok(OwnedRangeStatus::Ready(bytes)) = playback.poll_owned(ticket) else {
        panic!("complete window");
    };
    assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(3));
    assert_eq!(
        playback.lease_deadline(reader).expect("before copy"),
        original
    );
    while Instant::now() + Duration::from_secs(30) == original {
        std::thread::yield_now();
    }
    let store = t.host.store.clone();
    let copy = std::thread::spawn(move || {
        let mut output = [0; 3];
        bytes.copy_to(&*store, &mut output).expect("valid lease");
        output
    });
    assert_eq!(copy.join().expect("reader"), *b"bcd");
    assert!(playback.lease_deadline(reader).expect("renewed lease") > original);
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    let expired = playback
        .seek(reader, 1, 3, Instant::now())
        .expect("deadline");
    assert!(matches!(
        playback.poll_owned(expired),
        Ok(OwnedRangeStatus::TimedOut(_))
    ));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn cancelling_the_lease_replacing_a_seek_or_revoking_access_discards_a_queued_reply() {
    for reason in ["close", "seek", "revoke", "wrong size"] {
        let t = Trial::new();
        let driver = Pieces::new(&t, choice(&[file(7)]));
        let mut playback = driver.playback();
        let reader = playback.open(file(7)).expect("lease");
        let ticket = playback.seek(reader, 0, 3, deadline()).expect("window");
        assert!(matches!(
            playback.poll_owned(ticket),
            Ok(OwnedRangeStatus::Waiting(_))
        ));
        driver.reply(driver.requests.borrow()[0].0, b"abcd");
        let Ok(OwnedRangeStatus::Ready(bytes)) = playback.poll_owned(ticket) else {
            panic!("complete window");
        };
        let expected = match reason {
            "close" => {
                playback.close_reader(reader).expect("release");
                StoreFailure::StalePlan
            }
            "seek" => {
                playback
                    .seek(reader, 2, 1, deadline())
                    .expect("new generation");
                StoreFailure::StalePlan
            }
            "revoke" => {
                t.host
                    .store
                    .revoke(t.client.scope.principal)
                    .expect("revoke");
                StoreFailure::Unauthorized
            }
            _ => StoreFailure::OutOfRange,
        };
        let mut output = [9; 3];
        let length = if reason == "wrong size" { 2 } else { 3 };
        assert_eq!(
            bytes.copy_to(&*t.host.store, &mut output[..length]),
            Err(expected.into())
        );
        assert_eq!(output, [9; 3]);
        drop(playback);
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    }
}

#[test]
fn cancelling_after_a_worker_reply_preserves_the_output_and_returns_its_charge() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("lease");
    let original = playback.lease_deadline(reader).expect("deadline");
    let ticket = playback.seek(reader, 0, 3, deadline()).expect("window");
    assert!(matches!(
        playback.poll_owned(ticket),
        Ok(OwnedRangeStatus::Waiting(_))
    ));
    driver.reply(driver.requests.borrow()[0].0, b"abcd");
    let Ok(OwnedRangeStatus::Ready(bytes)) = playback.poll_owned(ticket) else {
        panic!("complete window");
    };
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(3));
    let mut output = [9; 3];
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    assert_eq!(
        bytes.copy_to_unless_cancelled(
            &*t.host.store,
            &mut output,
            &cancelled,
            &std::sync::atomic::AtomicBool::new(false)
        ),
        Ok(false)
    );
    assert_eq!(output, [9; 3]);
    assert_eq!(
        playback.lease_deadline(reader).expect("cancelled"),
        original
    );
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}
