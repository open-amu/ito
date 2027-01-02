//! Count the actual settings on both native sessions as well as SQLite reservations.
//! A pending restriction can shrink the latter before reaching the driver.

#[path = "shares/inspection.rs"]
mod inspection;
#[path = "shares/interruption.rs"]
mod interruption;
#[path = "shares/task.rs"]
mod task;

use super::*;
use ito_contracts::Totals;
use ito_domain::NetworkConditions;
use ito_ports::{delivery::DeliverySnapshot, network::NetworkSessionSnapshot, store::StoreFailure};
use std::num::NonZeroU8;

fn routes(connections: u32, download: u32, upload: u32) -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(connections), Some(download), Some(upload)).expect("finite limits"),
    )
    .expect("tracker budget")
}

fn divide(t: &Trial, total: NetworkSettings, shares: u8, switching: bool) -> NetworkSnapshot {
    let network = t.host.network();
    let before = network.policy().expect("previous policy");
    let conditions = NetworkConditions {
        switching,
        ..Default::default()
    };
    network
        .configure_shared(
            &before,
            total,
            conditions,
            NonZeroU8::new(shares).expect("writers"),
        )
        .expect("change shares")
}

fn sibling(t: &Trial) -> (Driver, Binding) {
    let (driver, binding, manifest) = group::dispatch_sibling(t, registered);
    let task = binding.attempt.execution.task;
    let request = Request {
        scope: t.client.scope,
        window: t.client.window,
        command: Command::Select(Select {
            task,
            expected: t.host.snapshot(t.client.scope, task).control_version(),
            request: RequestId::new(11).expect("second selection"),
        }),
    };
    let choice = Selection::new(&manifest, manifest.manifest_id(), &[file(2)]).expect("choice");
    let input = SelectionInput::new(binding, choice).expect("selection");
    verify_selection(&t.host, &t.root, &driver, request, input, |sent| {
        assert_eq!(sent, Progress::Uncertain);
        let worker = t.host.controls(&driver);
        Ok(wait(|| {
            let step = worker.drive(binding).expect("selection");
            (step != Progress::Uncertain).then_some(step)
        }))
    });
    (driver, binding)
}

fn limits(settings: NetworkSettings) -> [u64; 3] {
    settings.limits().map_or([0; 3], |v| {
        [
            v.connections(),
            v.download().expect("finite download"),
            v.upload().expect("finite upload"),
        ]
        .map(u64::from)
    })
}

fn snapshot(t: &Trial, binding: Binding) -> NetworkSessionSnapshot {
    t.host
        .store
        .session_snapshot(t.host.history, binding)
        .expect("live binding")
}

struct Pair {
    t: Trial,
    other: Driver,
    policy: NetworkSnapshot,
    total: NetworkSettings,
    live: [NetworkAction; 2],
    facts: [DeliverySnapshot; 2],
    totals: Totals,
}

impl Pair {
    fn new(total: NetworkSettings, single: NetworkSettings) -> Self {
        let t = tracked(pieces::metadata());
        t.confirm(&[file(1)]);
        let policy = divide(&t, total, 1, false);
        step(&t, &policy, Prepared(CLOSED));
        let first = step(&t, &policy, Ready(single));
        let (other, second) = sibling(&t);
        assert_ne!(t.binding.id, second.id);
        assert_ne!(
            t.binding.attempt.execution.session,
            second.attempt.execution.session
        );
        let policy = divide(&t, total, 2, false);
        let worker = t.host.network().with_drivers(&other);
        let target = worker.prepare(&policy, second).expect("new arrival");
        assert_eq!(worker.drive(&target, first.context), Ok(Restricted(CLOSED)));
        let waiting = committed(&t.host, second);
        assert_eq!(waiting.stage, NetworkStage::Prepare(CLOSED));
        let pair = Self {
            totals: t.db.totals(),
            facts: [t.binding, second].map(|binding| snapshot(&t, binding).facts),
            t,
            other,
            policy,
            total,
            live: [first, waiting],
        };
        assert_eq!(pair.aggregate(), (limits(single), limits(single)));
        pair
    }

    fn driver(&self, index: usize) -> &Driver {
        [&self.t.driver, &self.other][index]
    }

    fn current(&self, index: usize) -> NetworkSessionSnapshot {
        snapshot(&self.t, self.live[index].binding)
    }

    fn aggregate(&self) -> ([u64; 3], [u64; 3]) {
        let mut actual = [0; 3];
        for (index, grant) in self.live.iter().enumerate() {
            assert_eq!(self.current(index).facts, self.facts[index]);
            let reply = observed(self.driver(index), grant, grant.settings());
            for (sum, amount) in actual.iter_mut().zip(limits(reply.actual)) {
                *sum += amount;
            }
        }
        let reserved = self
            .t
            .db
            .reader()
            .query_row(
                "SELECT coalesce(sum(session_connections),0), coalesce(sum(session_download),0),
                    coalesce(sum(session_upload),0) FROM tracker_allocations",
                [],
                |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?]),
            )
            .expect("profile reservation");
        for used in [actual, reserved] {
            for (amount, budget) in used.into_iter().zip(limits(self.total)) {
                assert!(amount <= budget, "{used:?} exceeds {:?}", self.total);
            }
        }
        (actual, reserved)
    }

    fn configure(&mut self, shares: u8, switching: bool) {
        let before = self.aggregate();
        self.policy = divide(&self.t, self.total, shares, switching);
        assert_eq!(self.aggregate(), before);
    }

    fn turn(&mut self, index: usize, expected: NetworkProgress) {
        let before = self.current(index);
        let previous = before.status.last_issued.expect("issued");
        let action = &self.live[index];
        let driver = inspection::Counted::new(self.driver(index));
        let worker = self.t.host.network().with_drivers(&driver);
        let target = worker
            .prepare(&self.policy, action.binding)
            .expect("fresh sample");
        assert_eq!(worker.drive(&target, action.context), Ok(expected));
        let current = self.current(index);
        let now = current.status.last_issued.expect("next");
        let installed = committed(&self.t.host, action.binding);
        assert_eq!(installed.policy, *self.policy.policy());
        assert_eq!(installed.settings(), expected.settings());
        assert_eq!(
            current.status.covers(&installed),
            matches!(expected, Ready(_) | Prepared(_))
        );
        let (sends, queries) = driver.calls();
        assert_eq!(sends, now.get() - previous.get());
        assert_eq!(sends, u64::from(installed != *action));
        // An expansion checks the published preparation before the send,
        // then the installation. A missing receipt needs exactly one query.
        let activation = sends == 1 && matches!(installed.stage, NetworkStage::Activate(_));
        assert_eq!(queries, if activation { 2 } else { 1 });
        self.live[index] = installed;
        self.aggregate();
    }

    fn finish(mut self) {
        self.policy = configure(&self.t.host, CLOSED);
        self.turn(0, Restricted(CLOSED));
        self.turn(1, Ready(CLOSED));
        assert_eq!(self.aggregate(), ([0; 3], [0; 3]));
        assert_eq!(self.t.db.totals(), self.totals);
        assert_eq!(
            self.other
                .pump(self.live[1].binding)
                .expect("second")
                .network_bytes,
            0
        );
        assert_eq!(self.t.settle().network_bytes, 0);
        self.other.close().expect("close second");
        self.t.driver.close().expect("close first");
    }
}

#[test]
fn indivisible_limits_reject_the_second_activation_without_spending_a_send_right() {
    for (total, first) in [
        (routes(1, 65_536, 8192), routes(1, 32_768, 4096)),
        (routes(8, 1, 8192), routes(4, 1, 4096)),
        (routes(8, 65_536, 1), routes(4, 32_768, 1)),
    ] {
        let mut pair = Pair::new(total, total);
        pair.turn(0, Ready(first));
        let before = pair.current(1);
        let driver = inspection::Counted::new(&pair.other);
        let worker = pair.t.host.network().with_drivers(&driver);
        for attempt in 1..=2 {
            let target = worker
                .prepare(&pair.policy, pair.live[1].binding)
                .expect("target");
            assert_eq!(
                worker.drive(&target, pair.live[1].context),
                Err(StoreFailure::QuotaExceeded.into())
            );
            assert_eq!(driver.calls(), (0, attempt));
            assert_eq!(pair.current(1), before);
            assert_eq!(pair.aggregate(), (limits(first), limits(first)));
        }
        pair.finish();
    }
}

#[test]
fn replacing_the_only_discovery_protocol_releases_the_last_connection_before_handoff() {
    let total = routes(1, 65536, 8192);
    let mut pair = Pair::new(total, total);
    pair.turn(0, Ready(routes(1, 32768, 4096)));
    // Both registrations support the other protocol. Outbound TCP on its
    // own cannot retain a peer allocation during this change of source.
    let replacement = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        total.limits().expect("same limits"),
    )
    .expect("replacement");
    pair.total = replacement;
    pair.configure(1, false);
    pair.turn(0, Restricted(CLOSED));
    pair.turn(1, Prepared(CLOSED));
    assert_eq!(pair.aggregate(), ([0; 3], [0; 3]));
    pair.turn(1, Ready(replacement));
    assert_eq!(pair.aggregate(), (limits(total), limits(total)));
    pair.finish();
}

#[test]
fn a_transport_only_limit_is_withdrawn_before_a_peer_grant_can_use_its_connection() {
    let t = tracked(pieces::metadata());
    t.confirm(&[file(1)]);
    let transport = tcp(1, 65_536, 8192);
    let first = divide(&t, transport, 1, false);
    step(&t, &first, Prepared(CLOSED));
    step(&t, &first, Ready(transport));
    let peer = routes(1, 65_536, 8192);
    let next = divide(&t, peer, 1, false);
    step(&t, &next, Prepared(CLOSED));
    step(&t, &next, Ready(peer));
    step(&t, &configure(&t.host, CLOSED), Ready(CLOSED));
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}
