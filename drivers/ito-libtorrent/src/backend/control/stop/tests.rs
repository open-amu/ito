//! A superseded candidate has no writer lifetime. A failed or delayed
//! close must still withhold the entire stop receipt after native join.

use super::*;
use ito_ports::{files::FileId, store::StoreFailure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Candidate {
    calls: Arc<AtomicUsize>,
    result: std::result::Result<(), StoreFailure>,
}

impl ManagedPayload for Candidate {
    fn matches(&self, _: &[FileId]) -> bool {
        false
    }

    fn try_close_uninstalled(self) -> std::result::Result<Option<Self>, StoreFailure> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Ok(Some(self));
        }
        self.result.map(|()| None)
    }

    fn close(self) -> std::result::Result<(), StoreFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.result
    }
}

#[test]
fn an_unused_group_delays_the_only_stop_receipt_and_never_repeats_join() {
    let now = Instant::now();
    for result in [
        Ok(()),
        Err(StoreFailure::OutcomeUnknown),
        Err(StoreFailure::Unauthorized),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let pins = Candidate {
            calls: calls.clone(),
            result,
        };
        let mut stop = Stop::Joining(Ok(Some(pins)));
        let waiting = Err(DriverError::Pending);
        assert_eq!(stop.poll(now, || waiting), waiting);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(stop.poll(now, || Ok(3)), waiting);
        assert_eq!(stop.poll(now, || unreachable!()), waiting);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            stop.poll(now + Duration::from_millis(10), || unreachable!()),
            result.map(|()| 3).map_err(DriverError::Storage)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn joining_a_disconnected_owner_consumes_the_waiting_candidate_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let pins = Candidate {
        calls: calls.clone(),
        result: Err(StoreFailure::Unavailable),
    };
    let mut stop = Stop::Joining(Ok(Some(pins)));
    assert_eq!(
        stop.poll(Instant::now(), || Ok(2)),
        Err(DriverError::Pending)
    );
    assert_eq!(
        stop.cancel(),
        Err(DriverError::Storage(StoreFailure::Unavailable))
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
