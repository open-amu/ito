//! Queued choices hold real files without fabricating a binding. Replaying
//! the same command after the real writer arrives must still find its receipt.

#[path = "preselection/replacement.rs"]
mod replacement;

use super::*;
use ito_contracts::managed::boundary_targets as targets;
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId, RequestId, SelectionStatus};
use ito_ports::{
    acceptance::{Command, Request, Select},
    files::SelectionInput,
    sources::{ContentId, MetainfoBytes, MetainfoLayout, SourceError},
};

struct Extraction(u8);

impl Extraction {
    fn bytes(&self) -> MetainfoBytes {
        MetainfoBytes::new([self.0], ContentId::V1([self.0; 20])).expect("fixture")
    }

    fn select(&self, file: u64) -> SelectionInput {
        SelectionInput::before_dispatch(
            self,
            ManifestId::new(71).expect("manifest"),
            &[FileId::new(file).expect("file")],
        )
        .expect("verified extraction")
    }
}

impl MetainfoLayout for Extraction {
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        let entries = [1, 2].map(|index| LayoutEntry::Payload {
            file_id: FileId::new(index).expect("file"),
            bytes: 16_384,
        });
        Ok((
            self.bytes(),
            FileManifest::new(manifest, 16_384, &entries).expect("layout"),
        ))
    }
}

fn request(client: Client, receipt: Receipt) -> Request {
    change(client, receipt, 2)
}

fn change(client: Client, receipt: Receipt, number: u64) -> Request {
    Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            task: receipt.task,
            expected: receipt.control_version,
            request: RequestId::new(number).expect("request"),
        }),
    }
}

#[test]
fn registration_manifest_requires_a_live_claim_in_the_same_history_and_execution() {
    use ito_ports::store::StoreEpoch;
    use ito_sqlite::StoreError;

    let (_db, host, client, _dir, root) = setup();
    let files = host.files(&root);
    let input = Extraction(1);
    let created = files
        .create_with_metainfo(client.create(1, 2, 3), &targets(), &input.bytes())
        .expect("create");
    let owner = host.snapshot(client.scope, created.task).execution();
    let lookup = |history, execution| host.store.registration_manifest(history, execution);
    assert_eq!(lookup(host.history, owner).expect("no layout"), None);
    let mut wrong = host.history;
    wrong.epoch = StoreEpoch::new(wrong.epoch.get() + 1).expect("other history");
    assert!(matches!(lookup(wrong, owner), Err(StoreError::WrongEpoch)));
    let mut stale = owner;
    stale.generation =
        ito_domain::Generation::new(owner.generation.get() + 1).expect("other owner");
    assert!(matches!(
        lookup(host.history, stale),
        Err(StoreError::StalePlan)
    ));
    let selected = files
        .select(request(client, created), input.select(2))
        .expect("queued");
    assert_eq!(
        lookup(host.history, owner).expect("layout"),
        ManifestId::new(71)
    );
    host.service
        .submit(client.remove(3, created.task, selected.control_version))
        .expect("remove");
    assert_eq!(files.release(created.task), Ok(true));
    assert!(matches!(
        lookup(host.history, owner),
        Err(StoreError::StalePlan)
    ));
}

#[test]
fn a_queued_selection_survives_reopen_and_replays_after_dispatch_with_the_original_provenance() {
    let (db, host, client, _dir, root) = setup();
    let files = host.files(&root);
    let input = Extraction(1);
    let created = files
        .create_with_metainfo(client.create(1, 2, 3), &targets(), &input.bytes())
        .expect("create");
    let select = request(client, created);
    let before = host.snapshot(client.scope, created.task);
    assert_eq!(
        files.select(select.clone(), Extraction(2).select(1)),
        Err(ServiceError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(host.snapshot(client.scope, created.task), before);
    let choice = input.select(1);
    let accepted = files
        .select(select.clone(), choice.clone())
        .expect("queued");
    let queued = host.snapshot(client.scope, created.task);
    assert_eq!(queued.revision().get(), 2);
    assert_eq!(queued.control_version().get(), 2);
    assert_eq!(
        queued.selection(),
        Some(SelectionStatus::Pending(choice.choice().key()))
    );
    assert_eq!(queued.writers().bindings().count(), 0);
    assert_eq!(
        db.reader()
            .query_row("SELECT count(*) FROM payload_claims", [], |r| r
                .get::<_, usize>(0))
            .expect("claims"),
        1
    );
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, created.task), queued);
    let driver = Driver {
        expected: targets(),
        registered: Some(input.bytes().content_id()),
        ..Driver::new(&host)
    };
    let attempt = host
        .delivery(&driver)
        .dispatch_files(created.task, &root)
        .expect("grant");
    let task = host.snapshot(client.scope, created.task);
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("writer"),
    };
    assert!(task.writers().contains(binding));
    assert_eq!(task.selection(), queued.selection());
    assert_eq!(task.confirmed_selection(), None);
    let files = host.files(&root);
    let totals = db.totals();
    assert_eq!(files.select(select.clone(), choice.clone()), Ok(accepted));
    for conflict in [
        input.select(2),
        Extraction(2).select(1),
        SelectionInput::new(binding, choice.choice().clone()).expect("writer"),
    ] {
        assert_eq!(
            files.select(select.clone(), conflict),
            Err(ServiceError::Storage(StoreFailure::RequestConflict))
        );
    }
    assert_eq!(db.totals(), totals);
    driver.stop();
    host.close();
    assert_eq!(db.reopen().snapshot(client.scope, created.task), task);
}

#[test]
fn a_queued_removal_drains_the_files_without_ever_dispatching_a_writer() {
    let (db, host, client, _dir, root) = setup();
    let files = host.files(&root);
    let input = Extraction(1);
    let created = files
        .create_with_metainfo(client.create(1, 2, 3), &targets(), &input.bytes())
        .expect("create");
    let select = request(client, created);
    let selected = files
        .select(select.clone(), input.select(2))
        .expect("queued");
    host.service
        .submit(client.remove(3, created.task, selected.control_version))
        .expect("remove");
    assert_eq!(files.release(created.task), Ok(true));
    assert_eq!(db.totals().claims, 0);
    assert_eq!(
        db.reader()
            .query_row("SELECT count(*) FROM payload_claims", [], |r| r
                .get::<_, usize>(0))
            .expect("claims"),
        0
    );
    host.close();
    let host = db.reopen();
    assert_eq!(
        host.files(&root).select(select, input.select(2)),
        Ok(selected)
    );
    assert!(host.snapshot(client.scope, created.task).is_released());
}
