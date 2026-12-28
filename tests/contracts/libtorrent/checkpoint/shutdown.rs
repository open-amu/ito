//! A final pause is a one-way host fence. It grants no stop evidence until
//! the native session has joined and all of its file locks have gone away.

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
        binding,
        selection: choice.key(),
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
        t.driver.restart_piece(history, binding, &choice, 0),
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
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    pause(&t);
    capture(&t, &choice, true);
    let (payload, _) = paths(&t);
    let alias = t.dir.path().join("alias");
    fs::hard_link(payload, &alias).expect("extra link");
    assert_eq!(close(&t), Err(StoreFailure::Unauthorized));
    fs::remove_file(alias).expect("repair after retirement");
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

#[cfg(unix)]
#[test]
fn only_an_actual_failed_file_audit_can_authorize_retirement_without_a_seal() {
    use ito_ports::checkpoint::UnsealedWriter;

    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    let history = t.host.history;
    let binding = t.binding;
    let retire = || UnsealedWriter::verify(&t.driver, history, binding);
    assert_eq!(
        retire().expect_err("no audit failure"),
        StoreFailure::Unauthorized
    );
    pause(&t);
    let other = t.choose(&[file(1)]);
    assert_eq!(
        t.driver.capture(history, binding, &other, true),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        retire().expect_err("no audit failure"),
        StoreFailure::Unauthorized
    );
    let (payload, _) = paths(&t);
    fs::remove_file(&payload).expect("unlink open file");
    assert_eq!(
        t.driver.capture(history, binding, &choice, true),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        t.driver.close_writer(history, binding),
        Err(StoreFailure::Busy)
    );
    let proof = wait(|| match retire() {
        Err(StoreFailure::Busy) => None,
        result => Some(result.expect("retired")),
    });
    assert_eq!(proof.binding(), binding);
    assert_eq!(proof.history(), history);
    assert_eq!(retire().expect("same proof").binding(), binding);
    assert_eq!(
        t.driver.close_writer(history, binding),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(t.driver.pump(binding), Err(DriverError::Closed));
    t.driver.close().expect("joined");
}
