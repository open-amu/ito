//! The profile inventory must cover every independently writable output,
//! even when some calls and pause observations were lost with the database.

#[path = "groups/pause.rs"]
mod pause;

use std::{
    fs,
    num::{NonZeroU16, NonZeroU64},
};

use ito_contracts::{Client, Database, Host, fake};
use ito_domain::{Binding, Creation};
use ito_ports::{
    acceptance::EngineService,
    control::{Action, ActionKind, ControlDriver, Outcome},
    delivery::{CreateDriver, CreateEvidence},
    recovery::{LiveWriter, RecoverySurvey},
    store::History,
};
use ito_runtime::RecoveryState;

use super::{driver::Writer, stop};

fn start(host: &Host, client: Client, writer: &Writer, request: u64, output: u64) -> LiveWriter {
    let task = host
        .service
        .submit(client.create(request, 20, output))
        .expect("accept")
        .task;
    let attempt = host.delivery(writer).dispatch(task).expect("dispatch");
    let state = host.snapshot(client.scope, task);
    let Creation::Bound(number, id) = state.creation() else {
        panic!("expected a bound writer");
    };
    assert_eq!(attempt.number, number);
    let binding = Binding { attempt, id };
    assert_eq!(
        writer.inventory(attempt),
        Ok(CreateEvidence::Bound(binding))
    );
    LiveWriter {
        binding,
        output: state.download().output,
        paused: false,
        payloads: ito_ports::recovery::PayloadCustody::Detached,
    }
}

fn check_writers(writer: &Writer, history: History, expected: &[LiveWriter]) {
    let inventory = writer.survey(history).expect("complete survey");
    assert_eq!(inventory.history, history);
    assert_eq!(inventory.writers.len(), expected.len());
    for live in expected {
        assert!(inventory.writers.contains(live), "missing writer {live:?}");
    }
}

#[test]
fn wrong_binding_does_not_stop_another_group_and_reuse_preserves_files() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let first = start(&host, client, &writer, 1, 30);
    let second = start(&host, client, &writer, 2, 31);
    assert_ne!(first.binding.id, second.binding.id);
    check_writers(&writer, host.history, &[first, second]);
    let wrong = Action {
        binding: Binding {
            attempt: first.binding.attempt,
            id: second.binding.id,
        },
        history: host.history,
        kind: ActionKind::Stop,
        id: NonZeroU64::MIN,
        legacy_stop_attempt: None,
    };
    let page = ito_ports::control::StopPageRequest {
        offset: 0,
        limit: 2,
    };
    assert_eq!(writer.control(wrong, page).outcome, Outcome::Unknown);
    assert_eq!(
        writer.inspect_control(wrong, page).outcome,
        Outcome::Unknown
    );
    for live in [first, second] {
        assert_eq!(
            writer.request(&format!("append {}", fake::key(live.binding.attempt))),
            "ok"
        );
        stop::assert_open(root.path(), live.output, 0);
    }

    let task = first.binding.attempt.execution.task;
    let version = host.snapshot(client.scope, task).control_version();
    host.service
        .submit(client.remove(3, task, version))
        .expect("remove first");
    stop::drain(&host, &writer, first.binding, root.path(), first.output);
    assert!(host.recovery(&writer).release(task).expect("drained"));
    check_writers(&writer, host.history, &[second]);
    assert_eq!(
        writer.request(&format!("append {}", fake::key(second.binding.attempt))),
        "ok"
    );
    stop::assert_open(root.path(), second.output, 1);

    let replacement = start(&host, client, &writer, 4, 30);
    assert_ne!(replacement.binding.id, first.binding.id);
    check_writers(&writer, host.history, &[second, replacement]);
    let path = fake::child_path(root.path(), replacement.output, 0);
    assert_eq!(
        fs::read_to_string(path).expect("original data"),
        "started\nsurvived\nsurvived\nstarted\n"
    );
    assert_eq!(writer.calls(), 3);
}

#[test]
fn unsettled_call_prevents_a_partial_survey_even_with_known_live_writers() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let active = start(&host, client, &writer, 1, 30);
    let second = host
        .service
        .submit(client.create(2, 21, 31))
        .expect("pending");
    assert_eq!(writer.request("interrupt"), "ok");
    let attempted = host
        .delivery(&writer)
        .dispatch(second.task)
        .expect("interrupted");
    assert!(
        !host
            .delivery(&writer)
            .inventory(attempted)
            .expect("in flight")
    );
    assert!(writer.survey(host.history).is_none());
    host.service
        .submit(client.remove(3, second.task, second.control_version))
        .expect("remove while in flight");
    host.close();
    assert_eq!(
        writer.request(&format!("terminate {}", fake::key(attempted))),
        "ok"
    );
    let host = db.reopen();
    check_writers(&writer, host.history, &[active]);
    db.advance(5);
    let page = host
        .recovery(&writer)
        .recover_page(None, NonZeroU16::new(2).expect("two owners"))
        .expect("retry in-flight attempt");
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].state, Ok(RecoveryState::Retained));
    assert_eq!(page[1].state, Ok(RecoveryState::Released));
    assert_eq!(db.totals().claims, 1);
    assert_eq!(writer.calls(), 2);
    stop::assert_open(root.path(), active.output, 0);
}

#[test]
fn every_writer_missing_from_the_backup_must_retire_before_verification() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let known = start(&host, client, &writer, 1, 30);
    host.store.backup(&backup.path()).expect("backup");
    let lost = start(&host, client, &writer, 2, 31);
    let other = start(&host, client, &writer, 3, 32);
    host.close();

    let restored = backup.restore();
    check_writers(&writer, restored.history, &[known, lost, other]);
    assert!(
        !restored
            .recovery(&writer)
            .verify_restore()
            .expect("missing writers")
    );
    assert_eq!(
        writer.request(&format!("retire {}", fake::key(lost.binding.attempt))),
        "ok"
    );
    check_writers(&writer, restored.history, &[known, other]);
    assert!(
        !restored
            .recovery(&writer)
            .verify_restore()
            .expect("one silent writer")
    );
    assert_eq!(
        writer.request(&format!("retire {}", fake::key(other.binding.attempt))),
        "ok"
    );
    check_writers(&writer, restored.history, &[known]);
    assert!(
        restored
            .recovery(&writer)
            .verify_restore()
            .expect("known writer accounted for")
    );
    stop::assert_open(root.path(), known.output, 0);
}
