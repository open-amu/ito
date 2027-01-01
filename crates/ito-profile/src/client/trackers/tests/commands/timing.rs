//! Reuse the ordinal but never the previous address's result or backoff.
//! No lookup returns an address, so the transport cannot open a socket.

use super::*;
use crate::{
    MAX_DNS_ANSWERS,
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings, Resolver, TrackerError,
    fixture::eventually,
};
use std::{net::Ipv4Addr, sync::atomic::AtomicBool};

#[derive(Default)]
struct Refuse {
    first: AtomicUsize,
    replacement: AtomicUsize,
    ready: AtomicBool,
}

impl Resolver for Refuse {
    fn lookup(
        &self,
        name: &str,
        _: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
    ) -> Result<usize, TrackerError> {
        if name == "first.invalid" {
            self.first.fetch_add(1, Ordering::Relaxed);
            Err(TrackerError::Unavailable)
        } else {
            assert!(name == "other.invalid");
            self.replacement.fetch_add(1, Ordering::Release);
            if self.ready.load(Ordering::Acquire) {
                Err(TrackerError::Unavailable)
            } else {
                Err(TrackerError::Busy)
            }
        }
    }
}

#[test]
fn a_live_replacement_has_its_own_failure_and_a_duplicate_keeps_the_backoff() {
    let dns = Arc::new(Refuse::default());
    let (_sessions, _temp, host, app) =
        profile_with(|o| o.keys(Arc::new(Keys::default())).resolver(dns.clone()));
    let task = create(&app, false, false);
    let id = task.execution().task;
    let added = app
        .configure_task(id, add("http://first.invalid/announce?opaque=old"), None)
        .expect("initial address");
    let running = app.resume(id, Some(added)).expect("start");
    let network = NetworkSettings::new(
        [HttpTracker, OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65536), Some(8192)).expect("limits"),
    )
    .expect("HTTP trackers");
    host.configure_network(network, Default::default())
        .expect("confirm");
    let observed = |domain: &str, version| {
        eventually(|| {
            let sites = app.trackers(id).expect("status");
            assert_eq!(sites.len(), 1);
            let site = &sites[0];
            assert!(site.domain == domain);
            assert_eq!(site.slot, SLOT);
            assert_eq!(site.control_version, version);
            let Some(last) = site.last else {
                return false;
            };
            assert_eq!(last, Err(TrackerError::Unavailable));
            site.next.is_some_and(|wait| !wait.is_zero())
        });
    };
    observed("first.invalid", running);
    let edit = replace("http://other.invalid:8080/renewed?opaque=new");
    let version = app
        .configure_task(id, edit.clone(), Some(running))
        .expect("replace");
    assert_eq!(version.get(), running.get() + 1);
    let before = dns.first.load(Ordering::Relaxed);
    assert!(before > 0);
    // The old address had a definite failure. The new one has only a
    // local refusal, even though it uses the same ordinal.
    eventually(|| dns.replacement.load(Ordering::Acquire) > 0);
    check(&app, id, version, &["other.invalid"]);
    dns.ready.store(true, Ordering::Release);
    observed("other.invalid", version);
    let calls = dns.replacement.load(Ordering::Relaxed);
    assert!(calls > 0);
    assert_eq!(app.configure_task(id, edit, Some(version)), Ok(version));
    observed("other.invalid", version);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
    assert_eq!(dns.first.load(Ordering::Relaxed), before);
    assert_eq!(dns.replacement.load(Ordering::Relaxed), calls);
}
