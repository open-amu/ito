//! A session protects a reader through a working scan. Failed scans
//! and stale control versions must leave the slot available to others.

use super::*;

#[test]
fn an_automatic_recheck_without_reader_demand_stays_busy_until_resume() {
    let (checking, writer, selection) = scanning(2);
    let sealed = checking
        .checkpoint(
            writer,
            selection.key(),
            ito_domain::CheckpointSerial::new(1).expect("first"),
            ito_domain::SelectionProgress::new(Completion::Incomplete, 0, 1).expect("missing"),
        )
        .expect("verified");
    let running = sealed.observed_pause(writer, false).expect("resume");
    let demand = Demand::default();
    let now = Instant::now();
    assert!(!demand.reader_pending(&checking, now));
    assert!(demand.waiting_for_writer(&checking, now));
    assert!(demand.waiting_for_writer(&sealed, now));
    assert!(!demand.waiting_for_writer(&running, now));
}

#[test]
fn only_the_first_turn_after_resume_and_pending_control_starts_the_open_deadline() {
    let (checking, writer, selection) = scanning(2);
    let sealed = checking
        .checkpoint(
            writer,
            selection.key(),
            ito_domain::CheckpointSerial::new(1).expect("first"),
            ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("verified");
    let running = sealed.observed_pause(writer, false).expect("resume");
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let demand = Demand::default();
    demand.set_time(start);
    assert!(demand.request_reader(&checking, start));
    demand.serving(&checking, Hold::default(), false);
    demand.set_time(at(600));
    demand.serving(&sealed, Hold::default(), false);
    demand.set_time(at(660));
    demand.serving(&running, Hold::default(), true);
    demand.set_time(at(720));
    demand.serving(&running, Hold::default(), false);
    demand.set_time(at(749));
    demand.serving(&running, Hold::default(), false);
    assert!(demand.reader_pending(&running, at(749)));
    assert!(!demand.reader_pending(&running, at(750)));
}

#[test]
fn an_unusable_writer_cannot_keep_a_slot_for_a_pending_reader() {
    let (checking, writer, selection) = scanning(2);
    let sealed = checking
        .checkpoint(
            writer,
            selection.key(),
            ito_domain::CheckpointSerial::new(1).expect("first"),
            ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("verified");
    for (task, failure) in [(&checking, Local::Metainfo), (&sealed, Local::Files)] {
        let demand = Demand::default();
        let now = Instant::now();
        assert!(demand.request_reader(task, now));
        demand.serving(task, Hold::default(), false);
        let later = now + Duration::from_secs(600);
        assert!(demand.reader_pending(task, later));
        let blocked = Hold::Normal(failure);
        assert!(blocked.idle(task, None));
        demand.serving(task, blocked, false);
        assert!(!demand.reader_pending(task, later));
    }
}

#[test]
fn an_old_session_cannot_cancel_a_new_intent_or_leave_a_request_for_its_successor() {
    let (checking, writer, selection) = scanning(2);
    let task = checking.execution().task;
    let paused = checking
        .pause(task, checking.control_version())
        .expect("pause");
    let sealed = paused
        .checkpoint(
            writer,
            selection.key(),
            ito_domain::CheckpointSerial::new(1).expect("first"),
            ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("verified");
    let resumed = sealed
        .resume(task, sealed.control_version())
        .expect("resume");
    let demand = Demand::default();
    let now = Instant::now();
    assert!(demand.request_reader(&checking, now));
    demand.serving(&checking, Hold::default(), false);
    demand.serving(&paused, Hold::default(), false);
    assert!(!demand.reader_pending(&checking, now));
    assert!(!demand.reader_pending(&paused, now));
    assert!(demand.request_reader(&resumed, now));
    demand.serving(&checking, Hold::default(), false);
    demand.reader_opened(
        task,
        checking.control_version(),
        ito_domain::FileId::new(1).expect("file"),
    );
    demand.session_ended(task);
    assert!(demand.reader_pending(&resumed, now));
    demand.serving(&resumed, Hold::default(), false);
    demand.session_ended(task);
    assert!(!demand.reader_pending(&resumed, now));
}
