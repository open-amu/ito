//! An outer metainfo batch may arrive before or after the first selection.
//! Its tag, layout and retirement are independent of initial receipt replay.

#[path = "metadata/authority.rs"]
mod authority;
#[path = "metadata/retire.rs"]
mod retire;

use super::*;
use ito_contracts::managed::bind;
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId, RequestId, Selection, SourceId};
use ito_ports::{
    acceptance::{Command, Request, Select},
    files::SelectionInput,
    sources::{MetadataInput, MetadataStore, SealedMetadata},
};

fn manifest(id: u64, bytes: u64) -> FileManifest {
    FileManifest::new(
        ManifestId::new(id).expect("manifest"),
        4,
        &[LayoutEntry::Payload {
            file_id: FileId::new(1).expect("file"),
            bytes,
        }],
    )
    .expect("layout")
}

fn input(binding: Binding, content: FileManifest) -> MetadataInput {
    MetadataInput::new(binding, SourceId::new(2).expect("source"), content).expect("bounded layout")
}

fn metadata(host: &Host, client: Client, receipt: Receipt) -> Option<SealedMetadata> {
    host.store
        .load_metadata_sources(client.scope, receipt.task)
        .expect("authorized read")
}

fn failure(error: StoreFailure) -> SourceAdmissionError {
    SourceAdmissionError::Service(ServiceError::Storage(error))
}

#[test]
fn identical_initial_and_late_urls_require_distinct_authority_and_preserve_both_replays() {
    let (db, host, client, _dir, root) = setup();
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    vault.provision().expect("fresh profile");
    let files = host.files(&root);
    let request = client.create(1, 2, 3);
    let list = trackers(SECRET);
    let sources = files.sources(&vault);
    let first = sources
        .create(request.clone(), &targets(), &list)
        .expect("initial");
    let initial = load(&host, client, first);
    let (_writer, binding) = bind(&host, client, &root, first);
    let content = manifest(5, 9);
    let submit =
        |list: &SourceList| sources.supplement(client.scope, input(binding, content.clone()), list);
    let totals = db.totals();
    let snapshot = host.snapshot(client.scope, first.task);
    assert_eq!(submit(&list), Ok(()));
    let late = metadata(&host, client, first).expect("supplement");
    assert_eq!(late.manifest_id(), content.manifest_id());
    assert_eq!(late.sources().binding(), initial.binding());
    assert!(late.sources().tag() != initial.tag());
    assert_eq!(vault.verify_metadata(&late), Ok(()));
    assert_eq!(
        vault.verify(late.sources()),
        Err(SourceError::ProtectionFailed)
    );
    let swapped = SealedMetadata::new(content.manifest_id(), initial).expect("matching roles");
    assert_eq!(
        vault.verify_metadata(&swapped),
        Err(SourceError::ProtectionFailed)
    );
    let copied = SealedSources::new(
        late.sources().binding(),
        *late.sources().tag(),
        late.sources()
            .entries()
            .iter()
            .map(|e| SealedEntry::new(e.kind(), e.tier(), e.ciphertext().to_vec()).expect("slot"))
            .collect(),
    )
    .expect("same envelopes");
    let shifted =
        SealedMetadata::new(manifest(6, 9).manifest_id(), copied).expect("matching slots");
    assert_eq!(
        vault.verify_metadata(&shifted),
        Err(SourceError::ProtectionFailed)
    );
    assert_eq!(
        submit(&trackers("changed")),
        Err(failure(StoreFailure::RequestConflict))
    );
    assert_eq!(sources.create(request, &targets(), &list), Ok(first));
    drop(keys.take(client.scope.profile, KeySlot::Encryption(key_version(1))));
    assert_eq!(submit(&list), Ok(()));
    assert_eq!(metadata(&host, client, first), Some(late));
    assert_eq!(host.snapshot(client.scope, first.task), snapshot);
    assert_eq!(db.totals(), totals);
    redacted(
        &fs::read(db.path().with_extension("db-wal")).expect("WAL"),
        &keys,
    );
    assert_eq!(host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn the_first_verified_layout_constrains_both_sources_and_selection_in_either_order() {
    for select_first in [false, true] {
        let (db, host, client, _dir, root) = setup();
        let mut base = targets();
        base[0].kind = ito_ports::files::FileKind::Boundary;
        let first = host
            .files(&root)
            .create(client.create(1, 2, 3), &base)
            .expect("base files");
        let (_writer, binding) = bind(&host, client, &root, first);
        let keys = MemoryKeys::default();
        let vault = Vault::new(&keys, client.scope.profile, key_version(1));
        vault.provision().expect("fresh profile");
        let files = host.files(&root);
        let select = |content: &FileManifest| {
            let choice = Selection::new(
                content,
                content.manifest_id(),
                &[FileId::new(1).expect("file")],
            )
            .expect("selection");
            let selection = SelectionInput::new(binding, choice).expect("bounded");
            files.select(
                Request {
                    scope: client.scope,
                    window: client.window,
                    command: Command::Select(Select {
                        request: RequestId::new(3).expect("select"),
                        task: first.task,
                        expected: first.control_version,
                    }),
                },
                selection,
            )
        };
        let submit = |content| {
            files.sources(&vault).supplement(
                client.scope,
                input(binding, content),
                &trackers(SECRET),
            )
        };
        let layout = manifest(5, 9);
        if select_first {
            select(&layout).expect("first selection");
        } else {
            submit(layout.clone()).expect("first supplement");
        }
        let registered = || {
            host.store
                .registration_manifest(host.history, binding.attempt.execution)
                .expect("registered layout")
        };
        let original = Some(layout.manifest_id());
        assert_eq!(registered(), original);
        let totals = db.totals();
        for changed in [manifest(6, 9), manifest(5, 10)] {
            if select_first {
                assert_eq!(submit(changed), Err(failure(StoreFailure::StalePlan)));
                assert_eq!(metadata(&host, client, first), None);
            } else {
                assert_eq!(
                    select(&changed),
                    Err(ServiceError::Storage(StoreFailure::StalePlan))
                );
            }
            assert_eq!(db.totals(), totals);
        }
        if select_first {
            submit(layout).expect("matching supplement");
        } else {
            select(&layout).expect("matching selection");
        }
        assert_eq!(registered(), original);
        assert_eq!(files.create(client.create(1, 2, 3), &base), Ok(first));
        assert_eq!(host.store.load_sources(client.scope, first.task), Ok(None));
        vault
            .verify_metadata(&metadata(&host, client, first).expect("independent supplement"))
            .expect("valid");
    }
}
