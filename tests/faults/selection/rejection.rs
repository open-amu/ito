//! SIGKILL after the refusal transaction must preserve both the effective
//! priorities of the surviving writer and the consumed request version.

use super::*;
use ito_contracts::selection::verify_selection;
use ito_ports::control::{Outcome, Report};

fn assert_committed(db: &Database, action: Action, prior: Option<SelectionKey>) {
    let ActionKind::Select(key) = action.kind else {
        panic!("selection required");
    };
    let head = db
        .reader()
        .query_row(
            "SELECT h.selection_version,h.confirmed_version,(SELECT count(*) FROM payload_claims)
           FROM control_actions a JOIN selection_rejections r USING(control_id)
           JOIN selection_heads h ON h.execution_id=a.execution_id
          WHERE a.control_id=?1 AND a.state='not_applied' AND a.issued_epoch=?2
            AND r.reason='not_applied' AND r.selection_version=h.selection_version
            AND h.pending_version IS NULL",
            params![action.id, action.history.epoch.get()],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, Option<u64>>(1)?,
                    row.get::<_, u64>(2)?,
                ))
            },
        )
        .expect("independent reader sees committed refusal");
    let claimed_files = 1 + u64::from(prior.is_some());
    assert_eq!(
        head,
        (
            key.selection_version.get(),
            prior.map(|k| k.selection_version.get()),
            claimed_files
        )
    );
}

#[test]
fn killing_the_host_after_refusal_preserves_the_prior_group_and_consumes_the_rejected_version() {
    for changed in [false, true] {
        let db = Database::temporary();
        let host = db.create();
        let client = host.client(1);
        let history = host.history;
        let dir = tempfile::tempdir().expect("managed directory");
        let root = Root::register(dir.path(), history.profile).expect("root");
        let driver = Driver::new(host.session);
        let binding = bind(&host, client, &root, &driver);
        let task = binding.attempt.execution.task;
        let first = choice();
        let selection = if changed {
            driver.expect_selection(first.key());
            verify_selection(
                &host,
                &root,
                &driver,
                request(client, &host.snapshot(client.scope, task), 2),
                SelectionInput::new(binding, first.clone()).expect("first selection"),
                Ok,
            );
            first
                .replace(first.manifest_id(), first.selection_version(), &[file(8)])
                .expect("edit")
        } else {
            first
        };
        let before = host.snapshot(client.scope, task);
        let prior = before.confirmed_selection();
        let original = request(client, &before, 3);
        let input = SelectionInput::new(binding, selection.clone()).expect("incoming choice");
        let receipt = host
            .files(&root)
            .select(original, input.clone())
            .expect("accepted");
        let mut totals = db.totals();
        root.close();
        host.close();

        let (mut issuer, frame) = process::intercept(&db.path(), dir.path(), task);
        let action = issued(&db, history, binding, selection.key());
        let priorities = selection.priorities(selection.manifest()).expect("slots");
        assert_eq!(frame, process::frame(action, &priorities));
        issuer.reject();
        assert_committed(&db, action, prior);
        totals.events += 1;
        assert_eq!(db.totals(), totals);
        issuer.kill();

        let host = db.reopen();
        let root = Root::register(dir.path(), history.profile).expect("reopen root");
        assert_committed(&db, action, prior);
        let current = host.snapshot(client.scope, task);
        assert_eq!(current.latest_selection(), Some(selection.key()));
        assert_eq!(current.selection(), before.selection());
        assert_eq!(current.confirmed_selection(), prior);
        assert_eq!(current.control_version(), receipt.control_version);
        assert_eq!(current.revision().get(), receipt.revision.get() + 1);
        assert_eq!(
            driver.probe(selection.files()[0]),
            Err(StoreFailure::Unauthorized)
        );
        if changed {
            assert_eq!(driver.probe(file(3)), Ok(()));
        }
        assert_eq!(host.files(&root).select(original, input), Ok(receipt));
        let worker = host.controls(&driver);
        assert_eq!(worker.drive(binding), Ok(Progress::Idle));
        assert_eq!(worker.drive_selection(binding, &root), Ok(Progress::Idle));
        assert_eq!(
            worker.observe(Report {
                action,
                outcome: Outcome::NotApplied
            }),
            Ok(Progress::NotApplied)
        );
        assert_eq!(host.snapshot(client.scope, task), current);
        assert_eq!(driver.inspections(), 0);
        assert_eq!(db.totals(), totals);

        let next = Selection::after_rejection(
            selection.manifest(),
            current.latest_selection().expect("persisted high water"),
            &[file(3), file(8)],
        )
        .expect("new selection");
        assert_eq!(
            next.selection_version().get(),
            selection.selection_version().get() + 1
        );
        driver.expect_selection(next.key());
        let (_, confirmed) = verify_selection(
            &host,
            &root,
            &driver,
            request(client, &current, 4),
            SelectionInput::new(binding, next.clone()).expect("new choice"),
            Ok,
        );
        assert_eq!(confirmed.latest_selection(), Some(next.key()));
        assert_eq!(
            confirmed.control_version().get(),
            current.control_version().get() + 1
        );
        assert_eq!(driver.probe(file(3)), Ok(()));
        assert_eq!(driver.probe(file(8)), Ok(()));
        assert_eq!(driver.inspections(), 0);
        driver.close();
    }
}
