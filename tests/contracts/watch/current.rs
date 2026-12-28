//! A single-task read must agree with a snapshot despite unrelated
//! changes, retention or revocation between calls.

use super::*;
use ito_domain::TaskId;
use ito_ports::watch::Retention;

#[test]
fn a_visible_revision_keeps_its_own_sequence_when_other_tasks_advance_the_log() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let first = create(&host, client, 1);
    let paused = host
        .service
        .submit(client.pause(2, first.task, first.control_version))
        .expect("pause");
    let other = create(&host, client, 3);
    let all = view(&watch, client);
    assert_eq!(all.cursor().scanned(), other.sequence.get());
    let task = host.snapshot(scope, first.task);
    let row = &all.rows()[0];
    assert_eq!(row.sequence, paused.sequence);
    assert_eq!(row.desired, Desired::Paused);
    let expected = Some((task, row.clone()));
    let visible = || watch.current(scope, first.task).expect("read");
    assert_eq!(visible(), expected);
    watch
        .prune(
            host.history,
            Retention {
                seconds: u64::MAX,
                bytes: 0,
            },
        )
        .expect("prune");
    assert_eq!(db.totals().events, 0);
    assert_eq!(visible(), expected);
    assert_eq!(view(&watch, client), all);
}

#[test]
fn a_hidden_task_looks_missing_and_replacing_the_grant_revokes_both_reads() {
    let (_db, host, client) = setup();
    let watch = Watch::new(host.store.as_ref());
    let own = create(&host, client, 1);
    let hidden = create(&host, host.client(2), 2);
    let absent = TaskId::new(77).expect("missing");
    for task in [hidden.task, absent] {
        assert_eq!(watch.current(client.scope, task), Ok(None));
    }
    let replacement = host.client(1);
    for task in [own.task, hidden.task, absent] {
        assert_eq!(
            watch.current(client.scope, task),
            Err(Storage(StoreFailure::Unauthorized))
        );
    }
    assert_eq!(watch.current(replacement.scope, hidden.task), Ok(None));
    assert!(
        watch
            .current(replacement.scope, own.task)
            .expect("new grant")
            .is_some()
    );
}
