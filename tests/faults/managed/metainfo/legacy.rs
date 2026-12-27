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
