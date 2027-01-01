//! Edits preserve timing for the same authenticated address. Reusing an
//! ordinal does not transfer another site's interval or completion history.

use super::*;
use ito_domain::{
    Attempt as Number, BindingId, ControlVersion, CreateAttempt, Download, ExecutionId,
    InstanceEpoch, InstanceId, NetworkCapabilities, NetworkContext, NetworkPolicy, OutputId,
    Session, SourceId, Task, TaskId,
};
use ito_ports::{
    network::{NetworkSequence, NetworkStage, TrackerEvent, TrackerReply},
    store::{History, ProfileId, StoreEpoch},
};
use std::num::NonZeroU16;

struct Clock(u64);

impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        Duration::from_secs(self.0)
    }
}

const FIRST: TrackerSlot = TrackerSlot::Initial(NonZeroU16::MIN);
const SECOND: TrackerSlot = TrackerSlot::Initial(NonZeroU16::new(2).expect("second"));
const HTTPS: TrackerProtocol = TrackerProtocol::Https;
const ADDRESS: Option<TrackerKey> = Some(TrackerKey::new([1; 32]));
const OTHER: Option<TrackerKey> = Some(TrackerKey::new([2; 32]));

fn route(sequence: u64) -> NetworkAction {
    let task = Task::new(
        TaskId::new(1).expect("task"),
        ExecutionId::new(2).expect("execution"),
        Session {
            instance: InstanceId::new(3).expect("instance"),
            epoch: InstanceEpoch::new(4).expect("session"),
        },
        Download {
            source: SourceId::new(5).expect("source"),
            output: OutputId::new(6).expect("output"),
        },
    );
    let all = NetworkCapabilities::ALL;
    NetworkAction {
        history: History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(1).expect("history"),
        },
        binding: Binding {
            attempt: CreateAttempt {
                execution: task.execution(),
                number: Number::new(1).expect("create"),
            },
            id: BindingId::new(4).expect("binding"),
        },
        sequence: NetworkSequence::new(sequence).expect("activation"),
        stage: NetworkStage::Activate(NetworkSequence::new(sequence - 1).expect("prepare")),
        revision: task.revision(),
        control_version: ControlVersion::INITIAL,
        policy: NetworkPolicy::initial(),
        context: NetworkContext {
            build: all,
            driver: all,
            probe: all,
            source: all,
            user: all,
            privacy: SourcePrivacy::Public,
            output_authorized: true,
        },
        transfer: Default::default(),
    }
}

fn send<'a>(
    scheduler: &'a Scheduler,
    clock: &'a Clock,
    action: &'a NetworkAction,
    slot: TrackerSlot,
    key: Option<TrackerKey>,
) -> Attempt<'a> {
    let Due::Send(ticket) = scheduler
        .tracker(clock, action, slot, key, HTTPS, false)
        .expect("reserve")
    else {
        panic!("unexpected interval");
    };
    ticket
}

fn reply(mut ticket: Attempt<'_>) {
    let reply = TrackerReply {
        interval: 100,
        min_interval: 50,
        peers: Vec::new(),
    };
    ticket.start(0);
    let event = ticket.event(1, false);
    ticket.success(event, 1, &reply);
    ticket.record(Ok(()));
}

#[test]
fn moving_a_tracker_forward_cannot_bypass_its_station_minimum() {
    let scheduler = Scheduler::default();
    let action = route(2);
    reply(send(&scheduler, &Clock(0), &action, SECOND, ADDRESS));
    let current = scheduler
        .tracker(&Clock(1), &action, FIRST, ADDRESS, HTTPS, false)
        .expect("moved");
    assert!(matches!(current, Due::Wait(delay) if delay == Duration::from_secs(99)));
    assert_eq!(
        scheduler.tracker_timing(action.binding, FIRST, ADDRESS, &Clock(1)),
        Ok(TrackerTiming {
            last: Some(Ok(())),
            next: Some(Duration::from_secs(99)),
        })
    );
    assert!(matches!(
        scheduler.tracker(&Clock(2), &action, SECOND, ADDRESS, HTTPS, false),
        Ok(Due::Wait(_))
    ));
    let next = send(&scheduler, &Clock(100), &action, SECOND, ADDRESS);
    assert_eq!(next.event(0, false), TrackerEvent::Completed);
}

#[test]
fn a_different_tracker_at_the_same_ordinal_does_not_inherit_an_interval() {
    let scheduler = Scheduler::default();
    let action = route(2);
    reply(send(&scheduler, &Clock(0), &action, FIRST, ADDRESS));
    assert_eq!(
        scheduler.tracker_timing(action.binding, FIRST, OTHER, &Clock(1)),
        Ok(TrackerTiming::default())
    );
    let next = send(&scheduler, &Clock(1), &action, FIRST, OTHER);
    assert_eq!(next.event(0, false), TrackerEvent::Started);
}

#[test]
fn cancelled_handoffs_and_local_refusals_keep_the_last_result_but_honor_the_wire_delay() {
    let scheduler = Scheduler::default();
    let action = route(2);
    let timing = |now| {
        scheduler
            .tracker_timing(action.binding, FIRST, ADDRESS, &Clock(now))
            .expect("timing")
    };
    let mut failed = send(&scheduler, &Clock(0), &action, FIRST, ADDRESS);
    failed.start(0);
    failed.record(Err(TrackerError::Rejected));
    drop(failed);
    let last = Some(Err(TrackerError::Rejected));
    assert_eq!(
        timing(1),
        TrackerTiming {
            last,
            next: Some(Duration::from_secs(9))
        }
    );
    let mut skipped = send(&scheduler, &Clock(10), &action, SECOND, ADDRESS);
    assert_eq!(timing(10), TrackerTiming { last, next: None });
    assert!(matches!(
        scheduler.tracker(&Clock(10), &action, FIRST, ADDRESS, HTTPS, false),
        Err(WorkerError::Storage(StoreFailure::Busy))
    ));
    skipped.skip();
    drop(skipped);
    assert_eq!(timing(10), TrackerTiming { last, next: None });
    let mut cancelled = send(&scheduler, &Clock(11), &action, SECOND, ADDRESS);
    cancelled.start(0);
    cancelled.success(
        TrackerEvent::Started,
        1,
        &TrackerReply {
            interval: 60,
            min_interval: 30,
            peers: Vec::new(),
        },
    );
    drop(cancelled);
    assert_eq!(
        timing(12),
        TrackerTiming {
            last,
            next: Some(Duration::from_secs(59))
        }
    );
    let mut refused = send(&scheduler, &Clock(71), &action, SECOND, ADDRESS);
    refused.start(0);
    refused.record(Err(TrackerError::KeyUnavailable));
    drop(refused);
    assert_eq!(
        timing(72),
        TrackerTiming {
            last,
            next: Some(Duration::from_secs(9))
        }
    );
    reply(send(&scheduler, &Clock(81), &action, FIRST, ADDRESS));
    assert_eq!(timing(82).last, Some(Ok(())));
    scheduler.seal().expect("shutdown");
    assert_eq!(
        scheduler.tracker_timing(action.binding, FIRST, ADDRESS, &Clock(90)),
        Err(StoreFailure::Closed)
    );
}

#[test]
fn a_disconnected_renewal_shows_the_remaining_minimum_until_the_route_has_peers() {
    use crate::AnnounceProgress;
    use ito_ports::network::NetworkConnections;
    let scheduler = Scheduler::default();
    let original = route(2);
    let changed = route(4);
    let read = |at| {
        scheduler
            .tracker_timing(changed.binding, FIRST, ADDRESS, &Clock(at))
            .expect("timing")
    };
    reply(send(&scheduler, &Clock(0), &original, SECOND, ADDRESS));
    let mut renewal = send(&scheduler, &Clock(10), &changed, FIRST, ADDRESS);
    assert_eq!(
        renewal.deferred(NetworkConnections::default()),
        Some(AnnounceProgress::WaitingForInterval(Duration::from_secs(
            40
        )))
    );
    drop(renewal);
    assert_eq!(
        read(14),
        TrackerTiming {
            last: Some(Ok(())),
            next: Some(Duration::from_secs(36))
        }
    );
    let mut connected = send(&scheduler, &Clock(15), &changed, FIRST, ADDRESS);
    assert_eq!(
        connected.deferred(NetworkConnections {
            tcp_out: 1,
            ipv4: 1,
            ..Default::default()
        }),
        Some(AnnounceProgress::Deferred(Duration::from_secs(85)))
    );
    drop(connected);
    assert_eq!(read(16).next, Some(Duration::from_secs(84)));
}

#[test]
fn private_slots_and_unkeyed_batches_keep_their_original_exclusion_rules() {
    let scheduler = Scheduler::default();
    let mut private = route(2);
    private.context.privacy = SourcePrivacy::Private;
    let held = send(&scheduler, &Clock(0), &private, FIRST, ADDRESS);
    assert!(matches!(
        scheduler.tracker(&Clock(0), &private, SECOND, OTHER, HTTPS, false),
        Err(WorkerError::Storage(StoreFailure::Busy))
    ));
    reply(held);
    assert!(matches!(
        scheduler.tracker(&Clock(1), &private, FIRST, OTHER, HTTPS, false),
        Ok(Due::Wait(_))
    ));
    assert_eq!(
        scheduler
            .tracker_timing(private.binding, FIRST, None, &Clock(2))
            .expect("frozen")
            .last,
        Some(Ok(()))
    );
    let separate = TrackerSlot::Metadata(NonZeroU16::MIN);
    assert_eq!(
        scheduler.tracker_timing(private.binding, separate, None, &Clock(2)),
        Ok(TrackerTiming::default())
    );
    reply(send(&scheduler, &Clock(2), &private, separate, None));
}

#[test]
fn removing_slots_does_not_free_capacity_until_their_limits_expire() {
    let scheduler = Scheduler::default();
    let action = route(2);
    let token = |index: usize| {
        let mut tag = [0; 32];
        tag[..8].copy_from_slice(&(index as u64).to_be_bytes());
        Some(TrackerKey::new(tag))
    };
    for index in 0..MAX_SLOTS {
        reply(send(&scheduler, &Clock(1), &action, FIRST, token(index)));
    }
    for index in 0..MAX_SLOTS {
        assert_eq!(
            scheduler
                .tracker_timing(action.binding, SECOND, token(index), &Clock(101))
                .expect("read only")
                .last,
            Some(Ok(()))
        );
    }
    assert_eq!(
        scheduler
            .tracker(&Clock(3700), &action, SECOND, OTHER, HTTPS, false)
            .err(),
        Some(WorkerError::Storage(StoreFailure::Busy))
    );
    assert_eq!(
        scheduler.tracker_timing(action.binding, SECOND, OTHER, &Clock(3700)),
        Ok(TrackerTiming::default())
    );
    let schedule = scheduler.0.trackers.lock().expect("schedule");
    assert_eq!(schedule.0.len(), MAX_SLOTS);
    assert!(
        schedule
            .0
            .iter()
            .all(|entry| entry.state.is_some() && entry.last == Some(Ok(())))
    );
    drop(schedule);
    reply(send(&scheduler, &Clock(3701), &action, FIRST, OTHER));
    assert_eq!(
        scheduler.0.trackers.lock().expect("schedule").0.len(),
        MAX_SLOTS
    );
}
