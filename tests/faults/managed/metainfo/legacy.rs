//! Losing the supply reply must preserve a legacy task's first attachment
//! and the original receipt that had no metainfo.

use super::*;
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId};
use ito_ports::sources::{MetainfoLayout, MetainfoStatus, MetainfoStore, SourceError};
use ito_runtime::SourceAdmissionError;
use rusqlite::{Connection, config::DbConfig};

struct Extraction(MetainfoBytes);

impl MetainfoLayout for Extraction {
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        let layout = FileManifest::new(
            manifest,
            16_384,
            &[LayoutEntry::Payload {
                file_id: FileId::new(1).expect("file"),
                bytes: 32_768,
            }],
        )
        .expect("layout");
        Ok((self.0.clone(), layout))
    }
}

fn manifest() -> ManifestId {
    ManifestId::new(71).expect("manifest")
}

pub(super) fn supply(path: &Path, host: &Host, root: &Root) {
    let client = host.client(1);
    let files = host.files(root);
    let receipt = files
        .create(client.create(4, 20, 32), &managed::targets())
        .expect("legacy claim");
    // Reproduce the upgrade marker on a real file group. Only this fixture
    // connection bypasses the trigger. The writer always enforces it.
    let db = Connection::open(path).expect("fixture");
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .expect("fixture only");
    assert_eq!(
        db.execute(
            "UPDATE task_metainfo SET origin='legacy' WHERE task_id=?1 AND origin='absent'",
            [receipt.task.get()],
        )
        .expect("legacy marker"),
        1
    );
    drop(db);
    files
        .supply_metainfo(
            client.scope,
            receipt.task,
            manifest(),
            &Extraction(metainfo()),
        )
        .expect("committed before kill");
}

pub(super) fn verify(host: &Host, root: &Root) {
    let client = host.client(1);
    let files = host.files(root);
    let mut create = client.create(4, 20, 32);
    let receipt = host
        .service
        .receipt(client.scope, create.command.id())
        .expect("owner")
        .expect("legacy receipt");
    let task = receipt.task;
    let before = host.snapshot(client.scope, task);
    assert_eq!(before.revision().get(), 1);
    assert_eq!(
        host.store.metainfo_status(host.history, task),
        Ok(MetainfoStatus::Supplied(metainfo().content_id()))
    );
    assert_eq!(
        files.load_metainfo(client.scope, task),
        Ok(Some(metainfo()))
    );
    create.window = receipt.window;
    assert_eq!(files.create(create, &managed::targets()), Ok(receipt));
    let retry = |value| files.supply_metainfo(client.scope, task, manifest(), &Extraction(value));
    assert_eq!(retry(metainfo()), Ok(()));
    let different = MetainfoBytes::new([1], ContentId::V1([7; 20])).expect("other content");
    assert_eq!(
        retry(different),
        Err(SourceAdmissionError::Service(ServiceError::Storage(
            StoreFailure::RequestConflict
        )))
    );
    assert_eq!(
        files.load_metainfo(client.scope, task),
        Ok(Some(metainfo()))
    );
    assert_eq!(host.snapshot(client.scope, task), before);
}

fn choice(
    client: ito_contracts::Client,
    created: ito_ports::acceptance::Receipt,
) -> (
    ito_ports::acceptance::Request,
    ito_ports::files::SelectionInput,
) {
    use ito_ports::acceptance::{Command, Request, Select};
    let request = Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            task: created.task,
            expected: created.control_version,
            request: ito_domain::RequestId::new(6).expect("choice"),
        }),
    };
    let input = ito_ports::files::SelectionInput::before_dispatch(
        &Extraction(metainfo()),
        manifest(),
        &[FileId::new(1).expect("file")],
    )
    .expect("verified choice");
    (request, input)
}

pub(super) fn queue(host: &Host, root: &Root) {
    let files = host.files(root);
    let created = files
        .create_with_metainfo(
            host.client(1).create(5, 20, 33),
            &managed::boundary_targets(),
            &metainfo(),
        )
        .expect("create");
    let (request, input) = choice(host.client(1), created);
    files.select(request, input).expect("queued");
}

pub(super) fn verify_choice(host: &Host, root: &Root) {
    let client = host.client(1);
    let receipt = |command: ito_ports::acceptance::Command| {
        host.service
            .receipt(client.scope, command.id())
            .expect("owner")
            .expect("saved receipt")
    };
    let created = receipt(client.create(5, 20, 33).command);
    let (mut request, input) = choice(client, created);
    let selected = receipt(request.command.clone());
    request.window = selected.window;
    let task = host.snapshot(client.scope, created.task);
    assert_eq!(task.revision(), selected.revision);
    assert_eq!(
        task.selection(),
        Some(ito_domain::SelectionStatus::Pending(input.choice().key()))
    );
    assert_eq!(task.writers().bindings().count(), 0);
    assert_eq!(host.files(root).select(request, input), Ok(selected));
    assert_eq!(host.snapshot(client.scope, created.task), task);
}
