//! A durable task limit intersects the current share, never changing
//! either writer or taking the other session's unspent allocation.

use super::*;
use ito_domain::{DomainError, TaskLimits};
use ito_engine::PlanError;
use ito_ports::{
    acceptance::{ConfigureTask, Receipt, TaskSetting},
    network::SessionPlan,
};
use ito_runtime::ServiceError;

impl Pair {
    fn edit(&mut self, number: u64, value: TaskLimits) -> (Request, Receipt) {
        let before = self.aggregate();
        let old = &self.live[0];
        let counted = inspection::Counted::new(&self.t.driver);
        let worker = self.t.host.network().with_drivers(&counted);
        let stale_route = worker
            .prepare(&self.policy, old.binding)
            .expect("previous target");
        let original = &self.facts[0];
        let task = original.task.execution().task;
        let expected = original.task.control_version();
        let request = Request {
            scope: self.t.client.scope,
            window: self.t.client.window,
            command: Command::ConfigureTask(ConfigureTask {
                request: RequestId::new(number).expect("request"),
                task,
                expected,
                setting: TaskSetting::Limits(value),
            }),
        };
        let submit = |request| self.t.host.service.submit(request);
        let receipt = submit(request.clone()).expect("one durable edit");
        assert_eq!(receipt.task, task);
        assert_eq!(receipt.control_version.get(), expected.get() + 1);
        assert_eq!(receipt.revision.get(), original.task.revision().get() + 1);
        assert_eq!(submit(request.clone()), Ok(receipt));
        let stale = Request {
            command: Command::ConfigureTask(ConfigureTask {
                request: RequestId::new(number + 1).expect("late edit"),
                task,
                expected,
                setting: TaskSetting::Limits(original.transfer.limits),
            }),
            ..request
        };
        assert_eq!(
            submit(stale),
            Err(ServiceError::Planning(PlanError::Domain(
                DomainError::VersionConflict {
                    expected,
                    actual: receipt.control_version,
                }
            )))
        );
        self.totals.operations += 1;
        self.totals.receipts += 1;
        self.totals.events += 1;
        assert_eq!(self.t.db.totals(), self.totals);
        assert_eq!(
            stale_route.limits_for(receipt.control_version),
            Err(StoreFailure::StalePlan)
        );
        assert_eq!(
            worker.drive(&stale_route, old.context),
            Err(StoreFailure::StalePlan.into())
        );
        assert_eq!(counted.calls(), (0, 0));
        let latest = self.current(0).facts;
        assert_eq!(latest.task.execution(), original.task.execution());
        assert_eq!(latest.task.writers(), original.task.writers());
        assert_eq!(latest.task.desired(), original.task.desired());
        assert_eq!(latest.task.selection(), original.task.selection());
        assert_eq!(
            latest.task.checkpoint_serial(),
            original.task.checkpoint_serial()
        );
        assert!(!latest.task.rechecking());
        assert_eq!(latest.task.control_version(), receipt.control_version);
        assert_eq!(latest.task.revision(), receipt.revision);
        let mut updated = original.clone();
        updated.task = latest.task.clone();
        updated.transfer.limits = value;
        // Both edits immediately follow the last admissible control.
        // The second cannot skip the first ceiling even after a release.
        updated.transfer.continuous_from = Some(expected);
        assert_eq!(latest, updated);
        self.facts[0] = latest;
        // The intent cannot replace the previous live or reserved limits.
        assert_eq!(self.aggregate(), before);
        (request, receipt)
    }

    fn install(&mut self, target: NetworkSettings) {
        let old = &self.live[0];
        let current = self.current(0);
        let plan = SessionPlan::issue(
            self.t.host.history,
            &current.policy,
            &current.facts,
            old.binding,
            old.context,
            &current.status,
        )
        .expect("prepare edited route")
        .expect("one new send");
        assert_eq!(plan.next().action.stage, NetworkStage::Prepare(CLOSED));
        interruption::issue(self, 0, &plan);
        let late = interruption::withhold(self, 0, &plan);
        // Recovery inspects the physical withdrawal exactly once. The
        // delayed confirmation cannot grant or replace the activation.
        self.turn(0, Prepared(CLOSED));
        assert_eq!(self.live[0].transfer, self.facts[0].transfer);
        self.turn(0, Ready(target));
        assert_eq!(self.live[0].transfer, self.facts[0].transfer);
        assert_eq!(
            self.t.host.store.commit_session(&late),
            Err(StoreFailure::StalePlan)
        );
        self.turn(0, Ready(target));
    }
}

#[test]
fn a_live_task_limit_is_bounded_by_each_new_share_without_replacing_the_writer() {
    let total = routes(8, 65_536, 8192);
    let half = routes(4, 32_768, 4096);
    let mut pair = Pair::new(total, total);
    pair.turn(0, Ready(half));
    pair.turn(1, Ready(half));
    assert_eq!(pair.aggregate(), (limits(total), limits(total)));
    let capped = TaskLimits::new(Some(3), Some(24_576), Some(1024)).expect("task limits");
    let (old, receipt) = pair.edit(12, capped);
    let lower = routes(3, 24_576, 1024);
    pair.install(lower);
    pair.turn(1, Ready(half));
    let sum = [7, 57_344, 5120];
    assert_eq!(pair.aggregate(), (sum, sum));

    pair.configure(4, false);
    let quarter = routes(2, 16_384, 2048);
    let restricted = routes(2, 16_384, 1024);
    pair.turn(1, Restricted(quarter));
    pair.turn(0, Ready(restricted));
    let sum = [4, 32_768, 3072];
    assert_eq!(pair.aggregate(), (sum, sum));
    pair.edit(14, TaskLimits::default());
    assert_eq!(pair.t.host.service.submit(old), Ok(receipt));
    pair.install(quarter);
    pair.turn(1, Ready(quarter));
    assert_eq!(pair.aggregate(), (limits(half), limits(half)));
    pair.finish();
}

#[test]
fn the_maximum_task_grant_uses_an_inspected_withdrawal_and_rejects_a_late_receipt() {
    let total = routes(500, 65_536, 8192);
    let mut pair = Pair::new(total, routes(100, 65_536, 8192));
    let ordinary = routes(100, 32_768, 4096);
    pair.turn(0, Ready(ordinary));
    pair.turn(1, Ready(ordinary));
    let ceiling = TaskLimits::new(Some(200), None, None).expect("physical ceiling");
    let (edit, receipt) = pair.edit(12, ceiling);
    pair.install(routes(200, 32_768, 4096));
    pair.turn(1, Ready(ordinary));
    let used = [300, 65_536, 8192];
    assert_eq!(pair.aggregate(), (used, used));
    pair.edit(14, TaskLimits::default());
    assert_eq!(pair.t.host.service.submit(edit), Ok(receipt));
    pair.install(ordinary);
    let used = [200, 65_536, 8192];
    assert_eq!(pair.aggregate(), (used, used));
    pair.finish();
}
