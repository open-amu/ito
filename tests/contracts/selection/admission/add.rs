//! Acquire visible names only under the current grant. A short pin refusal
//! must preserve the same allocation without preserving its open leases.

use super::*;
use crate::interleaved::{Interleaved, SyncPoint};
use ito_contracts::Totals;
use ito_domain::Start;
use ito_ports::{
    acceptance::HostTaskId,
    files::{InitialSelection, Manifest, Payload},
    sources::{
        ContentId, FileName, MetainfoBytes, MetainfoLayout, SourceError, SourceList, TorrentNames,
    },
};
use ito_runtime::{AddInput, Files, scheduler::Capacity};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

fn no_sources(
    _: ito_runtime::SourceAccess,
) -> Result<ito_credentials::Vault<'static>, ito_runtime::SourceAdmissionError> {
    panic!("plain admission must not acquire credentials")
}

struct Extraction;

impl MetainfoLayout for Extraction {
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        let file_id = file(1);
        let names = TorrentNames::new(
            "film".into(),
            false,
            vec![FileName {
                file_id,
                path: "film".into(),
                bytes: 1,
            }],
        )?;
        let value = MetainfoBytes::new([1], ContentId::V1([1; 20]))?.with_names(Arc::new(names));
        let layout = FileManifest::new(
            manifest,
            16384,
            &[LayoutEntry::Payload { file_id, bytes: 1 }],
        )
        .expect("layout");
        Ok((value, layout))
    }
}

fn visible(dir: &ManagedDir) -> BTreeSet<OsString> {
    fs::read_dir(dir.path())
        .expect("output")
        .map(|entry| entry.expect("member").file_name())
        .collect::<BTreeSet<OsString>>()
}

fn saved(db: &Database, task: ito_domain::TaskId) -> String {
    db.reader()
        .query_row(
            "SELECT path FROM saved_files WHERE task_id=?1 AND file_id=1",
            [task.get()],
            |row| row.get(0),
        )
        .expect("one saved payload")
}

fn initial() -> InitialSelection {
    let manifest = ManifestId::new(1).expect("manifest");
    InitialSelection {
        host_task_id: HostTaskId::from_bytes([7; 16]),
        start: Start::Run,
        sharing: Default::default(),
        all_files: true,
        input: SelectionInput::before_dispatch(&Extraction, manifest, &[file(1)])
            .expect("selection"),
        metainfo: Extraction.for_manifest(manifest).expect("named").0,
    }
}

#[test]
fn revocation_after_the_guard_prevents_visible_allocation_until_a_new_grant_retries_add() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dir = ManagedDir::new().expect("empty output");
    let root = Root::register_downloads(dir.path(), host.history.profile).expect("downloads");
    let mut expected = visible(&dir);
    let initial = initial();
    let sources = SourceList::new();
    let input = |scope| AddInput::new(scope, initial.clone(), &sources);
    let reached = RefCell::new(Vec::new());
    let guarded = Interleaved {
        root: &root,
        interrupt: &|point| {
            reached.borrow_mut().push(point);
            if point == SyncPoint::AfterGuard {
                host.store.revoke(client.scope.principal).expect("revoke");
            }
            Ok(())
        },
    };
    let files = Files::new(
        host.store.as_ref(),
        host.history,
        &guarded,
        host.session,
        &host.scheduler,
    );
    assert_eq!(
        files.add(&mut input(client.scope), no_sources),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(
        (reached.into_inner(), visible(&dir)),
        (
            vec![SyncPoint::BeforeGuard, SyncPoint::AfterGuard],
            expected.clone()
        )
    );
    let fresh = host.client(1);
    let files = host.files(&root);
    let receipt = files
        .add(&mut input(fresh.scope), no_sources)
        .expect("same key and new grant");
    assert_eq!(files.add(&mut input(fresh.scope), no_sources), Ok(receipt));
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert!(expected.insert(OsString::from("film")));
    assert_eq!(visible(&dir), expected);
    assert!(dir.path().join("film").is_file());
    assert_eq!(saved(&db, receipt.task), "film");
    assert_eq!(
        host.snapshot(fresh.scope, receipt.task).latest_selection(),
        Some(initial.input.choice().key())
    );
}

#[test]
fn a_busy_pin_and_the_same_add_input_must_not_leave_a_second_visible_file() {
    refused(Retry::Finish);
}

#[test]
fn a_busy_pin_does_not_grant_a_replacement_file_the_original_identity() {
    refused(Retry::Replace);
}

#[test]
fn discarding_a_refused_add_returns_the_reservation_without_keeping_any_pins() {
    refused(Retry::Abandon);
}

#[test]
fn a_refused_add_for_another_history_must_release_the_original_preparation() {
    refused(Retry::WrongHistory);
}

enum Retry {
    WrongHistory,
    Finish,
    Replace,
    Abandon,
}

fn assert_unlocked(dir: &ManagedDir) {
    let leases = fs::read_dir(dir.path().join(".ito"))
        .expect("internal groups")
        .map(|entry| entry.expect("child").path())
        .filter(|path| {
            path.file_name()
                .expect("lease name")
                .to_string_lossy()
                .starts_with(".ito-lease-")
        })
        .collect::<Vec<_>>();
    assert_eq!(leases.len(), 1);
    for path in [leases[0].clone(), dir.path().join("film")] {
        fs::File::open(path)
            .expect("original object")
            .try_lock()
            .expect("no pins");
    }
}

fn refused(retry: Retry) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dir = ManagedDir::new().expect("empty output");
    let root = Root::register_downloads(dir.path(), host.history.profile).expect("downloads");
    let mut expected = visible(&dir);
    assert!(expected.insert(OsString::from("film")));
    let sources = SourceList::new();
    let mut input = AddInput::new(client.scope, initial(), &sources);
    let attempts = Cell::new(0);
    let guarded = Interleaved {
        root: &root,
        interrupt: &|point| {
            if point == SyncPoint::BeforePin {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 1 {
                    assert_eq!(visible(&dir), expected);
                    return Err(StoreFailure::Busy);
                }
            }
            Ok(())
        },
    };
    let files = Files::new(
        host.store.as_ref(),
        host.history,
        &guarded,
        host.session,
        &host.scheduler,
    );
    assert_eq!(
        files.add(&mut input, no_sources),
        Err(StoreFailure::Busy.into())
    );
    assert_eq!(attempts.get(), 1);
    assert_eq!(db.totals(), Totals::default());
    assert_unlocked(&dir);
    let usage = host.scheduler.usage().expect("prepared payloads");
    assert_eq!(usage.messages, 1);
    assert!(usage.bytes >= size_of::<(Manifest, Payload)>());
    match retry {
        Retry::WrongHistory => {
            let mut wrong = host.history;
            wrong.epoch = ito_ports::store::StoreEpoch::new(wrong.epoch.get() + 1)
                .expect("different history");
            let foreign = Files::new(
                host.store.as_ref(),
                wrong,
                &guarded,
                host.session,
                &host.scheduler,
            );
            assert_eq!(
                foreign.add(&mut input, no_sources),
                Err(StoreFailure::Unauthorized.into())
            );
            assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
            assert_eq!(attempts.get(), 1);
            assert_eq!(db.totals(), Totals::default());
            assert_eq!(visible(&dir), expected);
            assert_unlocked(&dir);
            return;
        }
        Retry::Abandon => {
            drop(input);
            assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
            assert_eq!(db.totals(), Totals::default());
            assert_unlocked(&dir);
            return;
        }
        Retry::Replace => {
            let outside = ManagedDir::new().expect("outside downloads");
            let original = outside.path().join("preserved");
            let target = dir.path().join("film");
            fs::rename(&target, &original).expect("move aside");
            fs::write(&target, b"other").expect("stranger");
            assert_eq!(
                files.add(&mut input, no_sources),
                Err(StoreFailure::Unauthorized.into())
            );
            assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
            assert_eq!(db.totals(), Totals::default());
            assert_eq!(visible(&dir), expected);
            assert_eq!(fs::read(&target).expect("stranger"), b"other");
            assert_eq!(fs::metadata(&original).expect("original").len(), 0);
            assert_unlocked(&dir);
            // A definite refusal ended that attempt. A new allocation
            // still cannot claim the unrelated file at the old spelling.
            let receipt = files.add(&mut input, no_sources).expect("fresh allocation");
            assert_eq!(files.add(&mut input, no_sources), Ok(receipt));
            assert!(expected.insert(OsString::from("film(1)")));
            assert_eq!(visible(&dir), expected);
            assert!(dir.path().join("film(1)").is_file());
            assert_eq!(saved(&db, receipt.task), "film(1)");
            assert_eq!(fs::read(target).expect("stranger"), b"other");
            assert_eq!(fs::metadata(original).expect("original").len(), 0);
            assert_eq!(db.totals(), Totals::created(1));
            assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
            return;
        }
        Retry::Finish => {}
    }
    let receipt = files.add(&mut input, no_sources).expect("same submission");
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert_unlocked(&dir);
    assert_eq!(files.add(&mut input, no_sources), Ok(receipt));
    assert_eq!(attempts.get(), 2);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(visible(&dir), expected);
    assert!(dir.path().join("film").is_file());
    assert_eq!(saved(&db, receipt.task), "film");
    assert_eq!(
        host.snapshot(client.scope, receipt.task).latest_selection(),
        Some(initial().input.choice().key())
    );
}

#[test]
fn keeping_a_refused_add_in_the_last_ordinary_slot_leaves_removal_and_stop_deliverable() {
    use ito_runtime::{
        Controls, Service,
        scheduler::{Limits, Scheduler},
    };
    let t = Trial::new();
    let original = t.snapshot();
    let task = original.execution().task;
    let total = Capacity {
        messages: 2,
        bytes: 8 * 1024 * 1024,
    };
    let reserve = Capacity {
        messages: 1,
        bytes: 4096,
    };
    let scheduler = Scheduler::new(Limits::new(total, reserve, 2).expect("one slot per lane"));
    let dir = ManagedDir::new().expect("empty output");
    let root = Root::register_downloads(dir.path(), t.host.history.profile).expect("downloads");
    let guarded = Interleaved {
        root: &root,
        interrupt: &|point| {
            if point == SyncPoint::BeforePin {
                Err(StoreFailure::Busy)
            } else {
                Ok(())
            }
        },
    };
    let files = Files::new(
        t.host.store.as_ref(),
        t.host.history,
        &guarded,
        t.host.session,
        &scheduler,
    );
    let sources = SourceList::new();
    let mut input = AddInput::new(t.client.scope, initial(), &sources);
    let totals = t.db.totals();
    assert_eq!(
        files.add(&mut input, no_sources),
        Err(StoreFailure::Busy.into())
    );
    let pending = scheduler.usage().expect("ordinary reservation");
    assert_eq!(pending.messages, 1);
    assert_unlocked(&dir);
    let service = Service::new(t.host.store.clone(), t.host.session, &scheduler);
    assert_eq!(
        service.submit(t.client.create(11, 12, 13)),
        Err(StoreFailure::Busy.into())
    );
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.snapshot(), original);
    let removed = service
        .submit(t.client.remove(12, task, original.control_version()))
        .expect("urgent remove");
    assert_eq!(t.db.stops(), [t.binding.id.get()]);
    let worker = Controls::new(t.host.store.as_ref(), t.host.history, &t.driver, &scheduler);
    assert_eq!(worker.drive(t.binding), Ok(Progress::Drained));
    assert_eq!(scheduler.usage(), Ok(pending));
    let stopped = t.snapshot();
    assert_eq!(stopped.control_version(), removed.control_version);
    assert_eq!(stopped.desired(), ito_domain::Desired::Removed);
    drop(input);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(t.host.files(&t.root).release(task), Ok(true));
    assert!(t.snapshot().is_released());
}
