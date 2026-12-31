//! An invalidated probe can finish, but cannot hand off or replace a newer answer.

use super::*;
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

#[test]
fn eight_waiting_sessions_make_only_one_pass_through_an_unready_cache() {
    let (record, calls) = mpsc::channel();
    let probe = Probe::new(
        false,
        Bootstrap::default(),
        cache(move |name, _| {
            record.send(name.to_owned()).expect("lookup");
            Err(TrackerError::Busy)
        }),
    );
    let start = Instant::now();
    let poll = |ms| {
        for _ in 0..8 {
            assert!(
                probe
                    .resolve_with(
                        start + Duration::from_millis(ms),
                        || true,
                        |_| panic!("not ready")
                    )
                    .is_none()
            );
        }
        calls.try_iter().collect::<Vec<_>>()
    };
    let first = ["dht.libtorrent.org", "router.bittorrent.com"];
    assert_eq!(poll(0), first);
    assert!(poll(999).is_empty());
    assert_eq!(poll(1000), [first[1], first[0]]);
    probe.refresh();
    assert_eq!(poll(1000), first);
}

#[test]
fn withdrawal_during_lookup_or_route_selection_discards_the_result() {
    let authorized = Arc::new(AtomicBool::new(false));
    let change = authorized.clone();
    let probe = Probe::new(
        false,
        Bootstrap::new(&[ONE]).expect("input"),
        cache(move |_, answers| {
            assert!(change.swap(false, Ordering::AcqRel));
            answers[0] = PEER;
            Ok(1)
        }),
    );
    let current = || authorized.load(Ordering::Acquire);
    for allowed in [false, true] {
        authorized.store(allowed, Ordering::Release);
        assert!(
            probe
                .resolve_with(Instant::now(), current, |_| panic!("withdrawn"))
                .is_none()
        );
        assert!(!current());
    }
    let probe = Probe::new(
        false,
        Bootstrap::new(&["11.0.0.1:6881"]).expect("input"),
        cache(|_, _| panic!("literal")),
    );
    let active = Cell::new(true);
    assert!(
        probe
            .resolve_with(
                Instant::now(),
                || active.get(),
                |_| {
                    active.set(false);
                    Some(LOCAL.into())
                }
            )
            .is_none()
    );
    assert!(
        probe
            .resolve_with(Instant::now(), || true, |_| None)
            .is_none()
    );
}

#[test]
fn a_refresh_inside_lookup_discards_the_answer_and_a_panicking_caller_yields_the_slot() {
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{OnceLock, Weak},
    };

    let owner = Arc::new(OnceLock::<Weak<Probe>>::new());
    let refresh = owner.clone();
    let calls = AtomicUsize::new(0);
    let probe = Arc::new(Probe::new(
        false,
        Bootstrap::new(&[ONE]).expect("input"),
        cache(move |_, answers| {
            match calls.fetch_add(1, Ordering::AcqRel) {
                0 => refresh
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("owner")
                    .refresh(),
                1 => panic!("interrupted"),
                _ => {}
            }
            answers[0] = PEER;
            Ok(1)
        }),
    ));
    assert!(owner.set(Arc::downgrade(&probe)).is_ok());
    assert!(
        probe
            .resolve_with(Instant::now(), || true, |_| panic!("late answer"))
            .is_none()
    );
    assert!(
        catch_unwind(AssertUnwindSafe(|| probe.resolve_with(
            Instant::now(),
            || true,
            |_| None
        )))
        .is_err()
    );
    assert!(
        probe
            .resolve_with(Instant::now(), || true, |_| Some(LOCAL.into()))
            .is_some()
    );
}

#[test]
fn explicit_refresh_and_failures_only_retire_their_own_generation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let probe = Probe::new(
        false,
        Bootstrap::new(&[ONE]).expect("input"),
        cache(move |_, answers| {
            if observed.fetch_add(1, Ordering::AcqRel) == 0 {
                return Err(TrackerError::Busy);
            }
            answers[0] = PEER;
            Ok(1)
        }),
    );
    let start = Instant::now();
    assert!(
        probe
            .resolve_with(start, || true, |_| panic!("pending"))
            .is_none()
    );
    let retry = start + Duration::from_secs(1);
    std::thread::scope(|threads| {
        let (hold, pending) = mpsc::channel();
        let (let_go, resume) = mpsc::channel();
        let old = &probe;
        let late = threads.spawn(move || {
            old.resolve_with(
                retry,
                || true,
                |_| {
                    hold.send(()).expect("started");
                    resume
                        .recv_timeout(Duration::from_secs(5))
                        .expect("released");
                    Some(LOCAL.into())
                },
            )
        });
        pending
            .recv_timeout(Duration::from_secs(5))
            .expect("held probe");
        assert!(
            probe
                .resolve_with(Instant::now(), || true, |_| panic!("duplicate"))
                .is_none()
        );
        probe.refresh();
        let route = probe
            .resolve_with(Instant::now(), || true, |_| Some(PEER.into()))
            .expect("new generation");
        let_go.send(()).expect("release");
        assert!(late.join().expect("caller").is_none());
        assert!(probe.current(&route));
        assert!(
            probe
                .resolve_with(Instant::now(), || false, |_| panic!("withdrawn"))
                .is_none()
        );
        let cached = probe
            .resolve_with(Instant::now(), || true, |_| panic!("cached"))
            .expect("reuse");
        assert!(Arc::ptr_eq(&route, &cached));
        assert_eq!(calls.load(Ordering::Acquire), 3);
        probe.refresh();
        assert!(!probe.current(&route));
        let fresh = probe
            .resolve_with(Instant::now(), || true, |_| Some(PEER.into()))
            .expect("same address");
        probe.invalidate(&route);
        assert!(probe.current(&fresh));
        probe.invalidate(&fresh);
        assert!(!probe.current(&fresh));
        assert_eq!(calls.load(Ordering::Acquire), 4);
    });
}
