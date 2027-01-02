//! Rechecking unchanged priorities needs a settled pause, a new version
//! and its own readback. No new payload mapping is created.

use super::*;

fn installed(t: &Trial) -> Selection {
    let initial = choice(&[file(7)]);
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(2),
        t.input(initial.clone()),
        Ok,
    );
    initial
}

fn refuse(t: &Trial, retry: &Selection) {
    let before = t.snapshot();
    let counts = t.counts();
    assert_eq!(
        t.host
            .files(&t.root)
            .select(t.request(9), t.input(retry.clone())),
        Err(StoreFailure::InvalidPlan.into())
    );
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.counts(), counts);
}

#[test]
fn only_confirmed_pause_allows_a_fresh_check_of_the_same_files() {
    let mut t = Trial::new();
    let initial = installed(&t);
    let retry = initial.for_recheck(initial.key()).expect("advance");
    refuse(&t, &retry);
    let task = t.snapshot();
    t.host
        .service
        .submit(
            t.client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
    refuse(&t, &retry);
    let controls = t.host.controls(&t.driver);
    assert_eq!(controls.drive(t.binding), Ok(Progress::Applied));
    let skipped = retry.for_recheck(retry.key()).expect("skips a version");
    refuse(&t, &skipped);

    let request = t.request(4);
    let files = t.host.files(&t.root);
    let receipt = files
        .select(request.clone(), t.input(retry.clone()))
        .expect("recheck");
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Pending(retry.key()))
    );
    assert_eq!(t.driver.sends.get(), 1);
    assert_eq!(
        controls.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(t.snapshot().confirmed_selection(), Some(retry.key()));
    assert_eq!(controls.drive(t.binding), Ok(Progress::Idle));
    assert_eq!(
        controls.drive_selection(t.binding, &t.root),
        Ok(Progress::Idle)
    );
    t.host
        .service
        .submit(t.client.resume(5, receipt.task, receipt.control_version))
        .expect("resume");
    assert_eq!(t.snapshot().writers().binding_paused(t.binding), Some(true));
    assert_eq!(controls.drive(t.binding), Ok(Progress::Applied));
    assert_eq!(t.driver.sends.get(), 2);
    drop(t.host);
    t.host = t.db.reopen();
    assert_eq!(t.snapshot().confirmed_selection(), Some(retry.key()));
    assert_eq!(
        t.host.files(&t.root).select(request, t.input(retry)),
        Ok(receipt)
    );
    assert_eq!(t.driver.sends.get(), 2);
}

#[test]
fn a_new_pause_intent_cannot_hide_an_outstanding_resume() {
    let t = Trial::new();
    let initial = installed(&t);
    let task = t.snapshot();
    let paused = t
        .host
        .service
        .submit(
            t.client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Applied)
    );
    let resumed = t
        .host
        .service
        .submit(t.client.resume(4, paused.task, paused.control_version))
        .expect("resume");
    let proposal = Proposal::for_binding(&t.snapshot(), t.binding).expect("resume");
    t.host
        .store
        .begin_control(t.host.history, proposal)
        .expect("resume in progress");
    t.host
        .service
        .submit(t.client.pause(5, resumed.task, resumed.control_version))
        .expect("pause again");
    assert_eq!(t.snapshot().writers().binding_paused(t.binding), Some(true));
    refuse(&t, &initial.for_recheck(initial.key()).expect("advance"));
}
