//! Restart the host without a list of task IDs or original command objects.

use std::num::NonZeroU16;

use ito_contracts::{Database, Offline, fake};
use ito_ports::acceptance::EngineService;
use ito_runtime::{Recovered, RecoveryState};

use super::driver::Writer;

#[test]
fn paged_recovery_discovers_work_without_reissuing_a_create_or_skipping_the_next_owner() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("first");
    let second = host
        .service
        .submit(client.create(2, 11, 21))
        .expect("second");
    let root = tempfile::tempdir().expect("output");
    let driver = Writer::start(host.session, root.path());
    let task = host.snapshot(client.scope, first.task);
    let (_, key) = host.dispatch(&task, 1);
    assert_eq!(
        driver.request(&fake::create(key, task.download())),
        "bound 90"
    );
    host.service
        .submit(client.remove(3, first.task, first.control_version))
        .expect("remove");
    host.close();

    let host = db.reopen();
    let budget = NonZeroU16::MIN;
    let blocked = host
        .recovery(&Offline)
        .recover_page(None, budget)
        .expect("no driver");
    assert_eq!(
        blocked,
        [Recovered {
            task: first.task,
            state: Ok(RecoveryState::DriverNotBuilt(host.session))
        }]
    );
    assert_eq!(
        host.delivery(&Offline)
            .pending(first.task)
            .expect("retained"),
        vec![key]
    );

    let page = host
        .recovery(&driver)
        .recover_page(None, budget)
        .expect("bind and send stop");
    assert_eq!(
        page,
        [Recovered {
            task: first.task,
            state: Ok(RecoveryState::Retained)
        }]
    );
    assert_eq!(db.stops(), vec![90]);
    assert_eq!(db.totals().claims, 2);
    for child in 0..2 {
        for _ in 0..3 {
            assert_eq!(
                driver.request(&format!("advance {} {child}", fake::key(key))),
                "ok"
            );
        }
    }
    host.close();
    let host = db.reopen();
    let page = host
        .recovery(&driver)
        .recover_page(None, budget)
        .expect("inspect stop");
    assert_eq!(
        page,
        [Recovered {
            task: first.task,
            state: Ok(RecoveryState::Released)
        }]
    );
    let next = host
        .recovery(&driver)
        .recover_page(Some(page[0].task), budget)
        .expect("next owner");
    assert_eq!(
        next,
        [Recovered {
            task: second.task,
            state: Ok(RecoveryState::ReadyToCreate)
        }]
    );
    assert!(
        host.recovery(&driver)
            .recover_page(Some(next[0].task), budget)
            .expect("end")
            .is_empty()
    );
    assert_eq!(
        host.recovery(&driver)
            .recover_page(None, budget)
            .expect("no tombstone"),
        next
    );
    assert_eq!(driver.calls(), 1);
    assert_eq!(db.totals().claims, 1);
}
