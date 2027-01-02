//! A final pause is a one-way host fence. It grants no stop evidence until
//! the native session has joined and all of its file locks have gone away.

#[cfg(unix)]
#[path = "shutdown/deletion.rs"]
mod deletion;
#[cfg(unix)]
#[path = "shutdown/flush.rs"]
mod flush;

use super::*;
use ito_domain::InstanceEpoch;
use ito_ports::shutdown::{ShutdownDriver, StoppedWriter};

fn pause(t: &Trial) {
    wait(|| {
        t.driver
            .pause_for_shutdown(t.host.history, t.binding)
            .expect("signal accepted")
            .then_some(())
    });
}

fn close(t: &Trial) -> Result<StoppedWriter, StoreFailure> {
    wait(|| match t.driver.close_writer(t.host.history, t.binding) {
        Err(StoreFailure::Busy) => None,
        result => Some(result),
    })
}

fn replay_concurrently(t: &Trial, receipt: StoppedWriter) {
    let driver = &t.driver;
    let StoppedWriter { history, binding } = receipt;
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            for _ in 0..128 {
                assert_eq!(driver.close_writer(history, binding), Ok(receipt));
            }
        });
        start.wait();
        for _ in 0..128 {
            assert_eq!(driver.pause_for_shutdown(history, binding), Ok(true));
        }
    });
}

fn assert_foreign_rejected(t: &Trial) {
    let history = t.host.history;
    let binding = t.binding;
    let mut foreign = binding;
    let session = &mut foreign.attempt.execution.session;
    session.epoch = InstanceEpoch::new(session.epoch.get() + 1).expect("later session");
    let mut wrong = binding;
    wrong.id = BindingId::new(binding.id.get() + 1).expect("other owner");
    let mut old = history;
    old.epoch = StoreEpoch::new(history.epoch.get() + 1).expect("other history");
    for (scope, writer, error) in [
        (history, foreign, StoreFailure::Unauthorized),
        (history, wrong, StoreFailure::Unauthorized),
        (old, binding, StoreFailure::WrongEpoch),
    ] {
        assert_eq!(t.driver.pause_for_shutdown(scope, writer), Err(error));
        assert_eq!(t.driver.close_writer(scope, writer), Err(error));
    }
}

#[test]
fn a_replayable_receipt_requires_the_original_binding_final_flush_and_closed_handles() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    let history = t.host.history;
    let binding = t.binding;
    assert_foreign_rejected(&t);
    let group = t
        .host
        .store
        .manifest(history, task.execution().task)
        .expect("base");
    let attach = || WriteHandle::attach(t.dir.path(), history.profile, &group);
    let pending = || t.driver.close_writer(history, binding);
    assert_eq!(pending(), Err(StoreFailure::Busy));
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    assert_eq!(
        running::capture_running(&t, &choice).verified,
        [true, false]
    );
    let read = PieceRequest {
        file: choice.files()[0],
        binding,
        selection: choice.key(),
        range: None,
        read_id: ReadId::new(1).expect("reader"),
        index: 1,
    };
    t.driver.request_piece(read, 0).expect("waiting reader");
    assert_eq!(t.driver.pause_for_shutdown(history, binding), Ok(false));
    assert_eq!(
        t.driver.submit_piece(&task, 1, b"aaatail".to_vec()),
        Err(DriverError::Closed)
    );
    assert_eq!(t.driver.start_transfer(&task), Err(DriverError::Closed));
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::StalePlan));
    assert_eq!(
        t.driver.request_piece(read, 0),
        Err(StoreFailure::StalePlan)
    );
    pause(&t);
    assert!(t.settle().paused);
    assert_eq!(t.driver.pause_for_shutdown(history, binding), Ok(true));
    assert_eq!(pending(), Err(StoreFailure::Busy));
    assert_eq!(
        t.driver.capture_running(history, binding, &choice),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver.capture(history, binding, &choice, false),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver.restart_cursor(history, binding, &choice),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver.recheck(history, binding, &choice, &scan(0)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver
            .capture(history, binding, &t.choose(&[file(1)]), true),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(pending(), Err(StoreFailure::Busy));
    assert_eq!(capture(&t, &choice, true).verified, [true, false]);
    assert_eq!(attach().err(), Some(StoreFailure::Busy));
    let receipt = StoppedWriter { history, binding };
    assert_eq!(close(&t), Ok(receipt));
    assert_eq!(t.driver.pause_for_shutdown(history, binding), Ok(true));
    assert_eq!(pending(), Ok(receipt));
    replay_concurrently(&t, receipt);
    assert_foreign_rejected(&t);
    assert_eq!(t.driver.pump(binding), Err(DriverError::Closed));
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::Closed));
    assert_eq!(t.driver.cancel_piece(read), Ok(()));
    assert_eq!(
        t.driver.capture(history, binding, &choice, true),
        Err(StoreFailure::Closed)
    );
    attach()
        .expect("lock released before proof")
        .close()
        .expect("attached");
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("join");
}

#[test]
fn a_user_pause_and_earlier_flush_do_not_replace_the_final_host_flush() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let initial = capture(&t, &choice, true);
    let snapshot = t.snapshot();
    pause(&t);
    let (_, edge) = paths(&t);
    let alias = t.dir.path().join("alias");
    fs::hard_link(edge, &alias).expect("extra link");
    assert_eq!(
        t.driver.capture(t.host.history, t.binding, &choice, true),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        t.driver.close_writer(t.host.history, t.binding),
        Err(StoreFailure::Busy)
    );
    fs::remove_file(alias).expect("repair");
    assert_eq!(capture(&t, &choice, true), initial);
    close(&t).expect("proof after successful final audit");
    assert_eq!(t.snapshot(), snapshot);
    t.driver.close().expect("join");
}

#[test]
fn a_close_error_never_turns_into_a_stopped_receipt_on_retry() {
    failed_close(|_| {});
}

#[cfg(unix)]
#[test]
fn lost_members_cannot_hide_an_alias_on_a_surviving_payload() {
    failed_close(|edge| fs::remove_file(edge).expect("unlink edge after capture"));
}

#[cfg(unix)]
#[test]
fn a_moved_folder_cannot_hide_an_alias_on_a_surviving_payload() {
    failed_close(|edge| {
        let folder = edge.parent().expect("group");
        fs::rename(folder, folder.with_file_name("moved")).expect("move after capture");
    });
}

#[cfg(unix)]
#[test]
fn an_empty_replacement_folder_cannot_attest_that_the_original_members_are_missing() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    pause(&t);
    capture(&t, &choice, true);
    let (payload, _) = paths(&t);
    let folder = payload.parent().expect("group");
    let moved = t.dir.path().join("saved");
    fs::rename(folder, &moved).expect("move original");
    fs::create_dir(folder).expect("empty replacement");
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    confirm_unsealed(&t);
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("explicit retirement");
    assert!(moved.join("edge").is_file());
    assert!(fs::read_dir(folder).expect("replacement").next().is_none());
}

fn failed_close(displace: impl FnOnce(&std::path::Path)) {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    pause(&t);
    capture(&t, &choice, true);
    let (payload, edge) = paths(&t);
    let alias = t.dir.path().join("alias");
    fs::hard_link(payload, &alias).expect("extra link");
    displace(&edge);
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    fs::remove_file(alias).expect("repair after retirement");
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    confirm_unsealed(&t);
    t.driver.close().expect("explicit retirement");
}

fn confirm_unsealed(t: &Trial) {
    assert_foreign_rejected(t);
    let retired = wait(|| {
        match ito_ports::checkpoint::UnsealedWriter::verify(&t.driver, t.host.history, t.binding) {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("joined original handles")),
        }
    });
    assert_eq!(retired.binding(), t.binding);
    assert_eq!(close(t), Err(StoreFailure::Unauthorized));
}

#[test]
fn an_alias_prevents_an_ordinary_join_without_explicit_retirement() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    pause(&t);
    capture(&t, &choice, true);
    let (payload, _) = paths(&t);
    fs::hard_link(payload, t.dir.path().join("alias")).expect("extra link");
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    assert_eq!(
        t.driver.close(),
        Err(DriverError::Storage(StoreFailure::Unauthorized))
    );
}

#[test]
fn a_writer_without_a_selection_closes_only_the_base_group() {
    let t = Trial::new(pieces::metadata(), 64);
    let snapshot = t.snapshot();
    pause(&t);
    let proof = close(&t).expect("no payload picker to flush");
    assert_eq!(proof.binding, t.binding);
    assert_eq!(proof.history, t.host.history);
    assert_eq!(t.snapshot(), snapshot);
    t.driver.close().expect("join");
}
