//! After reset the new files belong to the writer. Losing an old piece
//! cannot reject the priorities or keep the writer from stopping.

use super::*;
use ito_ports::control::{ControlDriver, ControlStore, Outcome, Pending, StopPageRequest};

#[test]
fn a_short_read_after_reset_confirms_the_choice_without_crediting_the_piece() {
    let t = Trial::new(pieces::metadata(), 64);
    let (middle, original, path) = truncate_middle(&t);
    let choice = middle
        .replace(
            middle.manifest_id(),
            middle.selection_version(),
            &[file(1), file(2)],
        )
        .expect("change");
    propose(&t, 4, &choice);
    let pending = t.snapshot();
    let totals = t.db.totals();
    assert!(t.settle().paused);
    assert_eq!(t.snapshot(), pending);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(t.drive(), Progress::Applied);
    let confirmed = t.snapshot();
    assert_eq!(confirmed.confirmed_selection(), Some(choice.key()));
    assert_eq!(confirmed.control_version(), pending.control_version());
    assert_eq!(confirmed.revision().get(), pending.revision().get() + 1);
    assert_eq!(confirmed.writers().binding_paused(t.binding), Some(true));
    assert_eq!(
        t.db.totals(),
        ito_contracts::Totals {
            events: totals.events + 1,
            ..totals
        }
    );
    assert_eq!(fs::metadata(&path).expect("existing payload").len(), 0);
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    assert_eq!(
        t.driver.submit_piece(&original, 0, pieces::first()),
        Err(DriverError::Unauthorized)
    );
    t.driver
        .submit_piece(&t.snapshot(), 0, pieces::first())
        .expect("fresh transfer");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    assert_eq!(fs::read(path).expect("repaired"), &pieces::first()[3..]);
    t.driver.close().expect("join");
}

#[test]
fn removal_after_a_failed_piece_read_can_stop_before_the_selection_reply() {
    let t = Trial::new(pieces::metadata(), 64);
    let (middle, _, _) = truncate_middle(&t);
    let choice = middle.for_recheck(middle.key()).expect("same choice");
    propose(&t, 4, &choice);
    let prior = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("pending");
    let Some(Pending::Inspect { action, .. }) = prior.pending else {
        panic!("missing inspection")
    };
    assert!(t.settle().paused);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    let id = prior.task.execution().task;
    t.host
        .service
        .submit(t.client.remove(6, id, prior.task.control_version()))
        .expect("remove");
    let files = t.host.files(&t.root);
    assert_eq!(files.release(id), Ok(false));
    assert_eq!(t.drive(), Progress::Drained);
    let stopped = t.snapshot();
    let totals = t.db.totals();
    let late = t.driver.inspect_control(
        action,
        StopPageRequest {
            offset: 0,
            limit: 1,
        },
    );
    assert_eq!(late.outcome, Outcome::Unknown);
    assert_eq!(t.host.controls(&t.driver).observe(late), Ok(Progress::Idle));
    assert_eq!(t.snapshot(), stopped);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(files.release(id), Ok(true));
    t.driver.close().expect("join");
}

#[test]
fn a_short_first_file_does_not_discard_a_readable_later_piece() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(1), file(2)]);
    let original = t.accept(2, choice.clone());
    for (index, bytes) in [(0, pieces::first()), (1, b"aaatail".to_vec())] {
        t.driver
            .submit_piece(&original, index, bytes)
            .expect("piece");
        assert_eq!(t.settle().piece, PieceState::Idle);
        assert_eq!(t.driver.have(t.binding, index), Ok(true));
    }
    pause(&t, 3);
    let first = fs::read_dir(directory(&t))
        .expect("group")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
                && fs::metadata(path).expect("payload").len() == 3
        })
        .expect("first payload");
    fs::write(&first, []).expect("truncate only piece zero");
    let same = choice.for_recheck(choice.key()).expect("recheck");
    propose(&t, 4, &same);
    assert!(t.settle().paused);
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(t.snapshot().confirmed_selection(), Some(same.key()));
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(t.driver.have(t.binding, 1), Ok(true));
    assert_eq!(fs::metadata(first).expect("preserved").len(), 0);
    t.driver.close().expect("join");
}
