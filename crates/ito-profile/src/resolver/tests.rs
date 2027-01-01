//! Hold the actual resolver workers at a controlled lookup. Every test
//! supplies the answer and observes cancellation without network traffic.

use super::*;
use crate::fixture::eventually;
use std::{net::SocketAddr, sync::mpsc};

mod bootstrap;
mod dual;
mod managed;

type Ipv4Reply = Result<Vec<Ipv4Addr>, TrackerError>;

fn addresses(result: impl IntoIterator<Item = SocketAddr>) -> Ipv4Reply {
    Ok(lookup::addresses(result)?.tracker()?.to_vec())
}

fn answer(values: Vec<Ipv4Addr>) -> Reply {
    lookup::addresses(values.into_iter().map(|ip| SocketAddr::from((ip, 0))))
}

fn controlled() -> (Lookups, mpsc::Receiver<(String, mpsc::Sender<Ipv4Reply>)>) {
    let (tx, rx) = mpsc::channel();
    let mut lookups = Lookups::default();
    lookups.query = Arc::new(move |name| {
        let (give, take) = mpsc::channel::<Ipv4Reply>();
        tx.send((name.to_owned(), give)).expect("accept");
        take.recv()
            .unwrap_or(Err(TrackerError::Unavailable))
            .and_then(answer)
    });
    (lookups, rx)
}

fn read(cache: &dyn Resolver, name: &str) -> Result<Vec<Ipv4Addr>, TrackerError> {
    let mut answer = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
    let count = cache.lookup(name, &mut answer)?;
    Ok(answer[..count].to_vec())
}

#[test]
fn repeated_absolute_names_share_a_single_lookup_and_expired_answers_are_not_used() {
    let (lookups, requests) = controlled();
    let cache = Cache::new(lookups.clone());
    assert_eq!(read(&cache, "Tracker.Invalid"), Err(TrackerError::Busy));
    let (name, give) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("started");
    assert_eq!(name, "tracker.invalid.");
    assert_eq!(read(&cache, "tracker.invalid."), Err(TrackerError::Busy));
    let values = vec![Ipv4Addr::new(11, 0, 0, 1), Ipv4Addr::new(11, 0, 0, 2)];
    give.send(Ok(values.clone())).expect("answer");
    eventually(|| lookups.idle());
    for _ in 0..2 {
        assert_eq!(read(&cache, "TRACKER.INVALID."), Ok(values.clone()));
    }
    assert!(requests.try_recv().is_err());
    let mut answers = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
    assert_eq!(
        cache.lookup_at("tracker.invalid", &mut answers, Instant::now() + FRESH),
        Err(TrackerError::Busy)
    );
    let (again, give) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("refresh");
    assert_eq!(again, name);
    cache.close();
    give.send(Ok(values)).expect("late");
    eventually(|| lookups.idle());
    assert_eq!(read(&cache, &name), Err(TrackerError::Cancelled));
}

#[test]
fn a_reopen_shares_the_limit_but_cannot_receive_an_earlier_reply() {
    let (lookups, requests) = controlled();
    let first = Cache::new(lookups.clone());
    let pending = Err(TrackerError::Busy);
    assert_eq!(read(&first, "a.invalid"), pending);
    let (_, old) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("first");
    first.close();
    let second = Cache::new(lookups.clone());
    assert_eq!(read(&second, "a.invalid"), pending);
    assert_eq!(read(&second, "b.invalid"), pending);
    let (name, active) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("second");
    assert_eq!(name, "b.invalid.");
    for _ in 0..3 {
        assert_eq!(read(&second, "c.invalid"), pending);
    }
    assert!(requests.try_recv().is_err());
    old.send(Ok(vec![Ipv4Addr::new(11, 0, 0, 1)]))
        .expect("late");
    active
        .send(Err(TrackerError::Unavailable))
        .expect("unavailable");
    eventually(|| lookups.idle());
    assert_eq!(read(&second, "b.invalid"), Err(TrackerError::Unavailable));
    assert_eq!(read(&second, "a.invalid"), pending);
    let (again, fresh) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("fresh");
    assert_eq!(again, "a.invalid.");
    let address = Ipv4Addr::new(11, 0, 0, 2);
    fresh.send(Ok(vec![address])).expect("fresh reply");
    eventually(|| lookups.idle());
    assert_eq!(read(&second, "a.invalid"), Ok(vec![address]));
    second.close();
    assert!(requests.try_recv().is_err());
}

#[test]
fn system_answers_must_be_nonempty_complete_and_global_before_use() {
    let ipv4 = Ipv4Addr::new(11, 0, 0, 1);
    let valid = SocketAddr::from((ipv4, 0));
    let ipv6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 0));
    assert_eq!(addresses([]), Err(TrackerError::Unavailable));
    assert_eq!(addresses([ipv6]), Err(TrackerError::Unavailable));
    assert_eq!(addresses([ipv6, valid]), Ok(vec![ipv4]));
    assert_eq!(
        addresses([valid, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))]),
        Err(TrackerError::Unavailable)
    );
    assert_eq!(
        addresses([valid; MAX_DNS_ANSWERS]),
        Ok(vec![ipv4; MAX_DNS_ANSWERS])
    );
    assert_eq!(
        addresses([valid; MAX_DNS_ANSWERS + 1]),
        Err(TrackerError::Unavailable)
    );
}

#[test]
fn an_overdue_query_keeps_its_slot_and_late_addresses_do_not_escape() {
    let (lookups, requests) = controlled();
    let cache = Cache::new(lookups.clone());
    let mut buffer = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
    let now = Instant::now();
    let name = "first.invalid.";
    let mut read_at = |at| cache.lookup_at(name, &mut buffer, at);
    assert_eq!(read_at(now), Err(TrackerError::Busy));
    let (_, old) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("first");
    assert_eq!(
        read_at(now + DEADLINE - Duration::from_nanos(1)),
        Err(TrackerError::Busy)
    );
    assert_eq!(read_at(now + DEADLINE), Err(TrackerError::Unavailable));
    assert!(!lookups.idle());
    assert!(requests.try_recv().is_err());
    old.send(Err(TrackerError::Unavailable)).expect("answer");
    eventually(|| lookups.idle());
    // The caller can rotate through both complete source lists before
    // observing the failure. This must not start a new lookup forever.
    assert_eq!(
        read_at(now + Duration::from_secs(256)),
        Err(TrackerError::Unavailable)
    );
    assert!(requests.try_recv().is_err());
    publish(
        &cache.answers,
        Record {
            name: "late.invalid.".into(),
            completed: now + DEADLINE,
            retry_ipv4: false,
            reply: answer(vec![Ipv4Addr::new(11, 0, 0, 1)]),
        },
        now,
    );
    assert_eq!(
        cache.lookup_at("late.invalid.", &mut buffer, now + DEADLINE),
        Err(TrackerError::Unavailable)
    );
    assert_eq!(buffer, [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS]);
}

#[test]
fn a_full_rotation_retains_every_answer_and_then_evicts_the_least_recently_read() {
    let rotation = SESSIONS.get() as usize * 2 * MAX_SOURCES + 16;
    let (lookups, requests) = controlled();
    let cache = Cache::new(lookups.clone());
    let now = Instant::now();
    let ip = Ipv4Addr::new(11, 0, 0, 1);
    let insert = |index| {
        publish(
            &cache.answers,
            Record {
                name: format!("{index}.invalid.").into(),
                completed: now,
                retry_ipv4: false,
                reply: answer(vec![ip]),
            },
            now,
        );
    };
    for index in 0..rotation {
        insert(index);
    }
    for index in 0..rotation {
        assert_eq!(read(&cache, &format!("{index}.invalid")), Ok(vec![ip]));
    }
    assert_eq!(read(&cache, "0.invalid"), Ok(vec![ip]));
    insert(rotation);
    assert_eq!(read(&cache, "0.invalid"), Ok(vec![ip]));
    assert_eq!(read(&cache, "1.invalid"), Err(TrackerError::Busy));
    let (name, give) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("evicted");
    assert_eq!(name, "1.invalid.");
    give.send(Ok(vec![ip])).expect("restored");
    eventually(|| lookups.idle());
    let table = cache.answers.lock().expect("answers");
    assert_eq!(rotation, CAPACITY);
    assert_eq!(table.as_ref().expect("open").len(), CAPACITY);
    assert!(requests.try_recv().is_err());
}
