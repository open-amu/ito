//! A late announcement retains the old observation. Neither a fresh
//! policy nor a new intent can inherit its success or failure.

use super::*;

#[test]
fn only_an_unchanged_route_shares_its_observation_with_an_earlier_worker() {
    let first = (NetworkVersion::INITIAL, ControlVersion::INITIAL);
    let new_policy = (NetworkVersion::new(2).expect("new policy"), first.1);
    let new_intent = (first.0, ControlVersion::new(2).expect("new intent"));
    for next in [first, new_policy, new_intent] {
        let mut route = Route {
            seen: Some(first),
            ..Route::default()
        };
        let pending = route.announcements.clone();
        route.prepare_announcements(next);
        assert_eq!(Arc::ptr_eq(&pending, &route.announcements), first == next);
        route.invalidate();
        route.prepare_announcements(first);
        assert!(!Arc::ptr_eq(&pending, &route.announcements));
    }
}
