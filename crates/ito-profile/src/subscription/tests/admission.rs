//! Hold every slot through the first refusal. Real shutdown can still
//! close the store after the last profile admission check.

use super::*;

#[test]
fn returning_a_snapshot_or_subscription_slot_satisfies_the_original_call() {
    let (_sessions, _temp, host, app) = profile();
    let capacity = app.shared.store.watch_capacity();
    let _others = (0..3)
        .map(|_| capacity.snapshot().expect("slot"))
        .collect::<Vec<_>>();
    let block = || {
        let last = capacity.snapshot().expect("last");
        *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || drop(last)));
    };
    block();
    let start = app.snapshot(Filter::All).expect("retry snapshot").cursor();
    block();
    let part = app.partition(None).expect("retry partition");
    assert_eq!(part.cursor().scanned(), start.scanned());
    let _streams = (0..15)
        .map(|_| capacity.subscription().expect("slot"))
        .collect::<Vec<_>>();
    let last = capacity.subscription().expect("last");
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || drop(last)));
    let stream = app
        .subscribe(start, NonZeroU16::MIN)
        .expect("retry subscription");
    assert_eq!(stream.last_applied(), start);
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    stream.cancel();
    assert!(capacity.subscription().is_ok());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_after_admission_reports_profile_closure_for_every_watch_entry() {
    let mut errors = Vec::new();
    for entry in 0..3 {
        let (_sessions, _temp, host, app) = profile();
        let start = app.snapshot(Filter::All).expect("snapshot").cursor();
        *app.shared.after_admission.lock().expect("gate") = Some(Box::new(move || {
            assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
        }));
        errors.push(match entry {
            0 => app.snapshot(Filter::All).err(),
            1 => app.partition(None).err(),
            _ => app.subscribe(start, NonZeroU16::MIN).err(),
        });
    }
    assert_eq!(errors, vec![Some(ProfileError::Closed); 3]);
}

#[test]
fn a_disconnected_stream_does_not_close_profile_admission() {
    let (_sessions, _temp, host, app) = profile();
    let (stream, start, _) = pending_change(&app);
    stream
        .with_stream(|queue| {
            queue.runtime.close();
            Ok(())
        })
        .expect("disconnect");
    let disconnected = ProfileError::Storage(StoreFailure::Closed);
    assert_eq!(stream.next_batch(WAIT).err(), Some(disconnected.clone()));
    assert_eq!(stream.acknowledge(start), Err(disconnected));
    assert_eq!(stream.last_applied(), start);
    assert!(app.subscribe(start, NonZeroU16::MIN).is_ok());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn an_exhausted_wait_after_queueing_never_skips_or_repeats_a_change() {
    let (_sessions, _temp, host, app) = profile();
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let stream = app.subscribe(start, NonZeroU16::MIN).expect("stream");
    add(&app, 2);
    let result = stream.with_stream(|queue| {
        let deadline = stream.advance(queue, Duration::ZERO)?;
        assert!(queue.awaiting_delivery);
        stream.shared.call_until::<()>(deadline, || Err(BUSY))
    });
    assert_eq!(result, Err(BUSY));
    assert_eq!(stream.last_applied(), start);
    for sequence in [1, 2] {
        let next = stream
            .next_batch(Duration::ZERO)
            .expect("poll")
            .expect("batch");
        let delivered = next.durable.expect("change").cursor();
        assert_eq!(delivered.scanned(), start.scanned() + sequence);
        stream.acknowledge(delivered).expect("ack");
        stream.acknowledge(delivered).expect("duplicate");
        assert_eq!(stream.last_applied(), delivered);
    }
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
