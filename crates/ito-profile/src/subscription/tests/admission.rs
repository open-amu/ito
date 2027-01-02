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
    let _streams = (0..15)
        .map(|_| capacity.subscription().expect("slot"))
        .collect::<Vec<_>>();
    let last = capacity.subscription().expect("last");
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || drop(last)));
    let mut start = None;
    for filter in [
        Filter::All,
        Filter::Task(crate::TaskId::new(1).expect("first")),
    ] {
        let stream = app.subscribe(filter).expect("retry subscription");
        assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
        let last = capacity.snapshot().expect("last");
        *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || drop(last)));
        let empty = stream.next(WAIT).expect("retry materialization");
        assert_eq!(empty, Some(ListUpdate::Full(Vec::new())));
        let cursor = applied(&stream);
        assert_eq!(cursor.filter(), filter);
        assert_eq!(*start.get_or_insert(cursor.scanned()), cursor.scanned());
        stream.cancel();
    }
    assert!(capacity.subscription().is_ok());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_after_admission_reports_profile_closure_for_every_watch_entry() {
    let mut errors = Vec::new();
    for entry in 0..4 {
        let (_sessions, _temp, host, app) = profile();
        let filter = if entry == 1 {
            Filter::Task(crate::TaskId::new(1).expect("first"))
        } else {
            Filter::All
        };
        let stream = app.subscribe(filter).expect("subscribe");
        if entry == 2 {
            start_empty(&stream);
        }
        *app.shared.after_admission.lock().expect("gate") = Some(Box::new(move || {
            assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
        }));
        errors.push(if entry == 3 {
            app.subscribe(Filter::All).err()
        } else {
            stream.next(Duration::ZERO).err()
        });
    }
    assert_eq!(errors, vec![Some(ProfileError::Closed); 4]);
}

#[test]
fn a_disconnected_stream_does_not_close_profile_admission() {
    let (_sessions, _temp, host, app) = profile();
    let (stream, start, _) = pending_change(&app);
    stream
        .with_stream(|queue| {
            following(queue).0.close();
            Ok(())
        })
        .expect("disconnect");
    let disconnected = ProfileError::Storage(StoreFailure::Closed);
    assert_eq!(stream.next(WAIT).err(), Some(disconnected.clone()));
    assert_eq!(stream.next(Duration::ZERO).err(), Some(disconnected));
    assert_eq!(applied(&stream), start);
    assert!(app.subscribe(Filter::All).is_ok());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn an_exhausted_wait_after_queueing_never_skips_or_repeats_a_change() {
    let (_sessions, _temp, host, app) = profile();
    let stream = app.subscribe(Filter::All).expect("subscribe");
    let start = start_empty(&stream);
    let first = create(&app);
    let result = stream.with_stream(|queue| {
        let (runtime, stage) = following(queue);
        super::super::polling::advance(runtime, stage, app.scope, |_| Duration::ZERO)?;
        assert!(matches!(stage, Poll::Queued));
        stream.shared.call_until::<()>(Instant::now(), || Err(BUSY))
    });
    assert_eq!(result, Err(BUSY));
    assert_eq!(applied(&stream), start);
    let key = crate::fixture::next_window(&app);
    let control_version = app
        .pause(first.task, Some(first.control_version))
        .expect("pause");
    let second = crate::fixture::receipt(&app, key).expect("pause receipt");
    assert_eq!(second.control_version, control_version);
    for receipt in [first, second] {
        let rows = changes(&stream);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].record.sequence, receipt.sequence);
        stream
            .with_stream(|queue| {
                let cursor = delivered(queue);
                assert_eq!(cursor.scanned(), receipt.sequence.get());
                following(queue).0.acknowledge(app.scope, cursor)?;
                following(queue).0.acknowledge(app.scope, cursor)?;
                assert_eq!(queue.cursor(), Some(cursor));
                Ok(())
            })
            .expect("repeat acknowledgment");
    }
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn revoked_streams_return_every_slot_even_before_their_first_list() {
    let (_sessions, _temp, host, app) = profile_with(|options| options.wait_budget(Duration::ZERO));
    let streams = (0..16)
        .map(|_| app.subscribe(Filter::All).expect("reserve"))
        .collect::<Vec<_>>();
    let next = host.client(app.scope.principal).expect("new grant");
    for stream in &streams {
        assert_eq!(
            stream.next(Duration::ZERO).err(),
            Some(StoreFailure::Unauthorized.into())
        );
    }
    let new = (0..16)
        .map(|_| next.subscribe(Filter::All).expect("reuse"))
        .collect::<Vec<_>>();
    assert_eq!(next.subscribe(Filter::All).err(), Some(BUSY));
    assert!(full(&new[0]).is_empty());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
