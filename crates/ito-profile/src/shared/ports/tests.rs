//! Reserving a port never authorizes a route. Even a withdrawn writer can
//! still own its listener while the registration is draining.

use crate::{
    Attempt, Binding, BindingId, CreateAttempt, InstanceEpoch, InstanceId, ManagedProfile,
    NetworkCapabilities, PrincipalId, ProfileError, ProfileOptions, SESSIONS, Session,
    ShutdownState, StoreFailure, fixture,
};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(15);

fn session(epoch: u64) -> Session {
    Session {
        instance: InstanceId::new(1).expect("instance"),
        epoch: InstanceEpoch::new(epoch).expect("epoch"),
    }
}

#[test]
fn high_profile_ids_reach_both_ends_of_the_default_range_without_narrowing() {
    let count = u16::from(SESSIONS.get());
    let starts = u64::from(12_001 - count);
    let boundary = u64::MAX - u64::MAX % starts;
    let first =
        |id| super::default_first(crate::ProfileId::new(id).expect("profile")).expect("block");
    assert_eq!(first(boundary - 1) + count, 32_000);
    assert_eq!(first(boundary), 20_000);
    assert_eq!(first(u64::MAX), first(u64::MAX % starts + starts));
}

#[test]
fn the_configured_base_must_leave_room_for_every_download_after_the_reserved_port() {
    let last = u16::MAX - u16::from(SESSIONS.get());
    let options = ProfileOptions::new("tasks.db", "output");
    for invalid in [0, 1023, last + 1, u16::MAX] {
        assert_eq!(
            options.clone().listening_port(invalid).err(),
            Some(StoreFailure::OutOfRange.into())
        );
    }
    assert!(options.listening_port(1024).is_ok());
    let (_sessions, _temp, host, app) =
        fixture::profile_with(|options| options.listening_port(last).expect("last valid block"));
    for offset in 1..=u16::from(SESSIONS.get()) {
        assert_eq!(
            app.shared
                .call(|| app.shared.listener_port(session(u64::from(offset)))),
            Ok(last + offset)
        );
    }
    assert!(app.shared.network.lock().expect("confirmation").is_none());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_reopen_uses_the_same_default_block_but_inherits_no_reservations() {
    let (_sessions, temp, host, app) = fixture::profile();
    let profile = host.profile_id();
    let first = app
        .shared
        .call(|| app.shared.listener_port(session(1)))
        .expect("first download");
    assert!(first > 20_000);
    assert!(first + u16::from(SESSIONS.get()) - 1 <= 32_000);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(
        app.shared.listener_port(session(1)),
        Err(ProfileError::Closed)
    );

    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
    let reopened = ManagedProfile::open(options.expected(profile)).expect("same history");
    let next = reopened
        .client(PrincipalId::new(1).expect("principal"))
        .expect("new grant");
    assert_eq!(
        next.shared.call(|| next.shared.listener_port(session(2))),
        Ok(first)
    );
    assert_eq!(reopened.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn only_the_matching_join_returns_a_port_even_after_withdrawal_and_late_replies() {
    let (_temp, client, row) = fixture::unscheduled();
    let shared = &client.shared;
    let mut execution = client.task(row.task).expect("ready").execution();
    execution.session = session(1);
    let writer = Binding {
        id: BindingId::new(1).expect("binding"),
        attempt: CreateAttempt {
            execution,
            number: Attempt::new(1).expect("attempt"),
        },
    };
    let port = |epoch| shared.listener_port(session(epoch));
    let busy = Err(ProfileError::Storage(StoreFailure::Busy));
    let first = port(1).expect("first");
    for n in 1..=u16::from(SESSIONS.get()) {
        assert_eq!(port(u64::from(n)), Ok(first + n - 1));
    }
    let next = u64::from(SESSIONS.get()) + 1;
    {
        let mut shares = shared.configuring().expect("no coordinator");
        assert_eq!(shares.wait(Instant::now()), None);
        assert_eq!(port(1), busy);
        shares
            .enter(writer, NetworkCapabilities::ALL, Instant::now())
            .expect("eligible");
        shares.leave(writer, Instant::now());
        shares.published();
        shares.joined(Session {
            instance: InstanceId::new(2).expect("other instance"),
            ..session(1)
        });
        shares.joined(session(next));
    }
    assert_eq!(port(next), busy);
    assert_eq!(port(1), Ok(first));
    shared.configuring().expect("join").joined(session(1));
    for n in 2..=u16::from(SESSIONS.get()) {
        assert_eq!(port(u64::from(n)), Ok(first + n - 1));
    }
    assert_eq!(port(next), Ok(first));
    shared.configuring().expect("late join").joined(session(1));
    assert_eq!(port(next + 1), busy);
    assert_eq!(port(next), Ok(first));
    for n in 2..=u16::from(SESSIONS.get()) {
        assert_eq!(port(u64::from(n)), Ok(first + n - 1));
    }
    shared.stop();
    shared.announcers.join().expect("join");
}
