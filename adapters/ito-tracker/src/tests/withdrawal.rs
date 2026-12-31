//! An answer can lose its grant while the cache is reading it. Even a
//! refusal from that lookup cannot identify a failing private site.

use super::*;
use std::sync::atomic::AtomicBool;

struct Answer {
    current: AtomicBool,
    result: Result<usize>,
}

impl Resolver for Answer {
    fn lookup(&self, _: &str, addresses: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize> {
        addresses[0] = Ipv4Addr::LOCALHOST;
        self.current.store(false, Ordering::Release);
        self.result
    }
}

#[test]
fn withdrawal_during_resolution_discards_pending_local_and_site_errors() {
    use SourcePrivacy::{Private, Public};
    use TrackerError::{Busy, Cancelled, Forbidden, Limit, RouteUnavailable, Unavailable};
    for (result, public, private) in [
        (Err(Unavailable), Unavailable, RouteUnavailable),
        (Err(Busy), Busy, Busy),
        (Err(Limit), Limit, RouteUnavailable),
        (Ok(0), Unavailable, Unavailable),
        (Ok(1), Forbidden, Unavailable),
    ] {
        for (privacy, expected) in [(Public, public), (Private, private)] {
            let mut request = sample(Http);
            request.privacy = privacy;
            let answer = Arc::new(Answer {
                current: AtomicBool::new(true),
                result,
            });
            let client = Client::new(MAX_TIMEOUT)
                .expect("client")
                .with_resolver(answer.clone());
            let send = |current: &dyn Fn() -> bool| {
                client
                    .announce("http://tracker.invalid", &request, current)
                    .err()
            };
            assert_eq!(
                send(&|| answer.current.load(Ordering::Acquire)),
                Some(Cancelled)
            );
            assert!(!answer.current.load(Ordering::Acquire));
            assert_eq!(send(&|| true), Some(expected));
            assert_eq!(client.active.load(Ordering::Relaxed), 0);
        }
    }
}
