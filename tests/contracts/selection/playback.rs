//! Every delivery rechecks the original caller, selection and writer. A
//! cached coordinate, readback or prior physical claim grants no authority.

#[path = "playback/recheck.rs"]
mod recheck;

use super::*;
use StoreFailure::{Corrupt, RecoveryRequired, StalePlan, Unauthorized, WrongEpoch};
use ito_domain::{ControlVersion, SelectionKey, TaskId};
use ito_ports::{
    playback::{PlaybackGrant, PlaybackSource, PlaybackStore},
    recovery::{LiveWriter, ProfileInventory, RecoveryStore},
};

fn grant(t: &Trial, key: SelectionKey, file_id: FileId) -> Result<PlaybackGrant, StoreFailure> {
    let task = t.binding.attempt.execution.task;
    t.host
        .store
        .playback_grant(t.client.scope, task, key, file_id)
}

fn confirm(t: &Trial, number: u64, selection: &Selection) {
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(number),
        t.input(selection.clone()),
        Ok,
    );
}

fn playing(t: &Trial) -> PlaybackGrant {
    let initial = choice(&[file(7)]);
    confirm(t, 2, &initial);
    grant(t, initial.key(), file(7)).expect("selected file")
}

#[test]
fn playback_resolves_only_confirmed_payloads_and_rechecks_the_exact_mapping() {
    let t = Trial::new();
    let selection = choice(&[file(7)]);
    let key = selection.key();
    let open = || grant(&t, key, file(7));
    assert_eq!(open(), Err(StalePlan));
    t.host
        .files(&t.root)
        .select(t.request(2), t.input(selection.clone()))
        .expect("set");
    assert_eq!(open(), Err(StalePlan));
    let worker = t.host.controls(&t.driver);
    t.driver.lose_reply.set(true);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(open(), Err(StalePlan));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));

    let snapshot = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let active = open().expect("readback");
    assert_eq!(active.binding(), Ok(t.binding));
    // No invalidation can be planned from a live writer. Even an otherwise
    // valid update of this very task cannot enter through playback.
    let pause = t
        .client
        .pause(3, snapshot.execution().task, snapshot.control_version());
    let ito_ports::acceptance::Command::Pause(command) = pause.command else {
        panic!("pause");
    };
    let plan = ito_ports::store::CommitPlan::pause(&snapshot, command).expect("valid plan");
    for grant in [
        active,
        PlaybackGrant {
            source: PlaybackSource::Direct(active.execution()),
            ..active
        },
    ] {
        assert!(matches!(
            t.host.store.direct_files(t.client.scope, grant),
            Err(StalePlan)
        ));
        assert_eq!(
            t.host
                .store
                .finish_recheck(t.client.scope, grant, plan.clone()),
            Err(StalePlan)
        );
        assert_eq!(
            t.host
                .store
                .invalidate_completion(t.client.scope, grant, plan.clone()),
            Err(StalePlan)
        );
    }
    assert_eq!(active.control_version, snapshot.control_version());
    assert_eq!(active.selection, key);
    assert_eq!(
        active.file,
        selection.manifest().file(file(7)).expect("payload")
    );
    assert_eq!(active.file.driver_index(), 2);
    assert_eq!((active.file.offset(), active.file.length()), (4, 5));
    for unselected in [file(u64::MAX), file(1), file(2)] {
        assert_eq!(grant(&t, key, unselected), Err(Unauthorized));
    }
    let mut other = key;
    other.manifest_id = ManifestId::new(72).expect("another layout");
    assert_eq!(grant(&t, other, file(7)), Err(StalePlan));
    let replacement = FileManifest::new(
        key.manifest_id,
        4,
        &[LayoutEntry::Payload {
            file_id: file(7),
            bytes: 5,
        }],
    )
    .expect("same file identity at another offset");
    let mut wrong = active;
    wrong.file = replacement.file(file(7)).expect("different coordinates");
    let recheck = |value| t.host.store.recheck_playback(t.client.scope, value);
    assert_eq!(recheck(active), Ok(()));
    assert_eq!(recheck(wrong), Err(StalePlan));
    wrong = active;
    wrong.source = PlaybackSource::Writer(Binding {
        id: BindingId::new(10).expect("another binding"),
        ..t.binding
    });
    assert_eq!(recheck(active), Ok(()));
    assert_eq!(recheck(wrong), Err(StalePlan));
    wrong = active;
    wrong.control_version = ControlVersion::new(3).expect("unissued version");
    assert_eq!(recheck(active), Ok(()));
    assert_eq!(recheck(wrong), Err(StalePlan));
    assert_eq!(recheck(active), Ok(()));
    assert_eq!(t.snapshot(), snapshot);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
    assert_eq!((t.driver.sends.get(), t.driver.inspections.get()), (1, 1));
}

#[test]
fn a_seventeenth_file_evicts_only_cached_coordinates_and_keeps_the_first_grant_valid() {
    let t = Trial::new();
    let manifest_id = ManifestId::new(81).expect("layout");
    let files: Vec<_> = (1..=17).map(file).collect();
    let entries: Vec<_> = files
        .iter()
        .map(|&file_id| LayoutEntry::Payload {
            file_id,
            bytes: file_id.get(),
        })
        .collect();
    let manifest = FileManifest::new(manifest_id, 4, &entries).expect("layout");
    let selected = Selection::new(&manifest, manifest_id, &files).expect("all files");
    confirm(&t, 2, &selected);
    let open = |&id| grant(&t, selected.key(), id).expect("current file");
    let first = open(&files[0]);
    for size in [16, 17] {
        for id in &files[..size] {
            assert_eq!(open(id).file, manifest.file(*id).expect("slot"));
        }
        assert_eq!(t.host.store.recheck_playback(t.client.scope, first), Ok(()));
    }
    assert_eq!(t.counts(), (1, 17, 17, 1));
}

#[test]
fn warmed_coordinates_cannot_hide_lost_claims_or_missing_readback() {
    for fault in [
        "DELETE FROM file_claims WHERE ordinal=1",
        "DELETE FROM payload_claims WHERE file_token=(
            SELECT file_token FROM payloads WHERE file_id=x'0000000000000007')",
        "DELETE FROM payload_claims WHERE file_token=(
            SELECT file_token FROM payloads WHERE file_id=x'FFFFFFFFFFFFFFFF')",
        "DELETE FROM control_actions WHERE kind='select'",
        "UPDATE bindings SET active=0",
    ] {
        let t = Trial::new();
        let selected = choice(&[file(7), file(u64::MAX)]);
        confirm(&t, 2, &selected);
        let active = grant(&t, selected.key(), file(7)).expect("warmed grant");
        let before = t.snapshot();
        assert_eq!(
            t.host.store.recheck_playback(t.client.scope, active),
            Ok(())
        );
        let injector = rusqlite::Connection::open(t.db.path()).expect("injector");
        assert_eq!(injector.execute(fault, []).expect("change one fact"), 1);
        assert_eq!(
            t.host.store.recheck_playback(t.client.scope, active),
            Err(Corrupt),
            "{fault}"
        );
        assert_eq!(t.snapshot(), before);
    }
}

#[test]
fn revocation_and_reauthorization_do_not_lend_a_cached_span_to_an_old_scope_or_another_user() {
    let t = Trial::new();
    let active = playing(&t);
    let owner = t.client.scope;
    let other = t.host.client(2).scope;
    let task = t.binding.attempt.execution.task;
    let store = &t.host.store;
    let open = |scope, target| {
        store.playback_grant(scope, target, active.selection, active.file.file_id())
    };
    assert_eq!(
        open(owner, TaskId::new(77).expect("missing")),
        Err(Unauthorized)
    );
    assert_eq!(open(other, task), Err(Unauthorized));
    assert_eq!(store.recheck_playback(owner, active), Ok(()));
    assert_eq!(store.recheck_playback(other, active), Err(Unauthorized));
    store.revoke(owner.principal).expect("revoke");
    assert_eq!(open(owner, task), Err(Unauthorized));
    assert_eq!(store.recheck_playback(owner, active), Err(Unauthorized));
    let renewed = t.host.client(1).scope;
    assert_eq!(store.recheck_playback(owner, active), Err(Unauthorized));
    assert_eq!(open(renewed, task), Ok(active));
}

#[test]
fn an_edit_blocks_both_sets_and_a_refusal_never_revives_the_original_window() {
    let t = Trial::new();
    let active = playing(&t);
    let first = choice(&[file(7)]);
    let next = first
        .replace(
            first.manifest_id(),
            first.selection_version(),
            &[file(u64::MAX)],
        )
        .expect("edit");
    t.host
        .files(&t.root)
        .select(t.request(3), t.input(next.clone()))
        .expect("accepted");
    assert_eq!(t.snapshot().confirmed_selection(), Some(first.key()));
    assert_eq!(grant(&t, first.key(), file(7)), Err(StalePlan));
    assert_eq!(grant(&t, next.key(), file(u64::MAX)), Err(StalePlan));
    t.driver.response.replace(Some(Outcome::NotApplied));
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::NotApplied)
    );
    let current = grant(&t, first.key(), file(7)).expect("effective fallback");
    assert_eq!(current.selection, active.selection);
    assert_ne!(current.control_version, active.control_version);
    assert_eq!(
        t.host.store.recheck_playback(t.client.scope, active),
        Err(StalePlan)
    );
    let edit = Selection::after_rejection(first.manifest(), next.key(), &[file(u64::MAX)])
        .expect("next version");
    confirm(&t, 4, &edit);
    assert_eq!(grant(&t, first.key(), file(7)), Err(StalePlan));
    assert_eq!(grant(&t, edit.key(), file(7)), Err(Unauthorized));
    let selected = grant(&t, edit.key(), file(u64::MAX)).expect("unsigned file identity");
    assert_eq!(selected.file.offset(), 0);
    assert_eq!(t.counts(), (3, 2, 2, 3));
}

#[test]
fn resume_cannot_open_playback_while_an_earlier_pause_is_in_flight_or_still_observed() {
    let t = Trial::new();
    let active = playing(&t);
    let open = || grant(&t, active.selection, file(7));
    let task = t.binding.attempt.execution.task;
    let paused = t
        .host
        .service
        .submit(t.client.pause(3, task, active.control_version))
        .expect("pause");
    assert_eq!(open(), Err(StalePlan));
    let proposal = Proposal::for_binding(&t.snapshot(), t.binding).expect("dispatch pause");
    let action = t
        .host
        .store
        .begin_control(t.host.history, proposal)
        .expect("pause grant");
    let resumed = t
        .host
        .service
        .submit(t.client.resume(4, task, paused.control_version))
        .expect("resume");
    assert_eq!(
        t.snapshot().writers().binding_paused(t.binding),
        Some(false)
    );
    assert_eq!(open(), Err(StalePlan));
    let worker = t.host.controls(&t.driver);
    assert_eq!(
        worker.observe(Report {
            action,
            outcome: Outcome::Unknown
        }),
        Ok(Progress::Uncertain)
    );
    assert_eq!(open(), Err(StalePlan));
    assert_eq!(
        worker.observe(Report {
            action,
            outcome: Outcome::Applied
        }),
        Ok(Progress::Applied)
    );
    assert_eq!(t.snapshot().writers().binding_paused(t.binding), Some(true));
    assert_eq!(open(), Err(StalePlan));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
    assert_eq!(
        open().expect("running").control_version,
        resumed.control_version
    );
    assert_eq!(
        t.host.store.recheck_playback(t.client.scope, active),
        Err(StalePlan)
    );
}

#[test]
fn removal_revokes_playback_before_drain_and_tombstones_cannot_read_retained_files() {
    let t = Trial::new();
    let active = playing(&t);
    let task = t.binding.attempt.execution.task;
    t.host
        .service
        .submit(t.client.remove(3, task, active.control_version))
        .expect("remove");
    let recheck = || t.host.store.recheck_playback(t.client.scope, active);
    assert_eq!(recheck(), Err(StalePlan));
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Drained)
    );
    assert_eq!(recheck(), Err(StalePlan));
    assert_eq!(t.host.files(&t.root).release(task), Ok(true));
    assert_eq!(t.counts(), (1, 1, 0, 1));
    assert_eq!(recheck(), Err(StalePlan));
}

#[test]
fn a_conflicting_writer_blocks_playback_with_the_same_confirmed_selection() {
    let t = Trial::new();
    let active = playing(&t);
    assert_eq!(
        t.host
            .delivery(&t.driver)
            .observe(ito_contracts::writer(t.binding.attempt, 10)),
        Ok(true)
    );
    let frozen = t.snapshot();
    assert!(frozen.is_frozen());
    assert_eq!(frozen.confirmed_selection(), Some(active.selection));
    assert_eq!(
        t.host.store.recheck_playback(t.client.scope, active),
        Err(RecoveryRequired)
    );
}

#[test]
fn a_restored_writer_needs_a_new_scope_survey_and_priority_readback_before_playback() {
    let mut t = Trial::new();
    let active = playing(&t);
    let original = t.client.scope;
    let backup = Database::temporary();
    t.host.store.backup(&backup.path()).expect("backup");
    t.host.close();
    t.host = backup.restore();
    t.client = t.host.client(1);
    let store = &t.host.store;
    assert_eq!(store.recheck_playback(original, active), Err(WrongEpoch));
    assert_eq!(grant(&t, active.selection, file(7)), Err(RecoveryRequired));
    let history = t.host.history;
    let watermark = store
        .recovery_watermark(history)
        .expect("barrier")
        .expect("held");
    t.driver.fence();
    let survey = ProfileInventory {
        history,
        sessions: vec![t.host.session],
        writers: vec![LiveWriter {
            binding: t.binding,
            output: t.snapshot().download().output,
            paused: false,
            payloads: t.driver.custody(),
        }],
    };
    assert_eq!(store.verify_inventory(history, watermark, survey), Ok(true));
    assert_eq!(grant(&t, active.selection, file(7)), Err(StalePlan));
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(grant(&t, active.selection, file(7)), Ok(active));
    assert_eq!(store.recheck_playback(original, active), Err(WrongEpoch));
}
