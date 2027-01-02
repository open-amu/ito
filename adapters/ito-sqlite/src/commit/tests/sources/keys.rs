//! Replay evidence survives release. A metadata-only admission also needs its original key.

use super::*;
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, FileId, FileManifest, LayoutEntry, ManifestId,
};
use ito_ports::{
    acceptance::Remove,
    sources::{MetadataInput, MetadataPlan, MetadataStore, SealedMetadata},
};

#[test]
fn a_released_batch_still_prevents_provisioning_a_different_replay_key() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let before = store.reserve_key().expect("empty");
    assert!(before.can_provision());
    let receipt = store
        .commit_sourced_files(
            request.clone(),
            plan.clone(),
            manifest(),
            sources(owner(request.clone(), &plan), 1, 2),
            None,
        )
        .expect("create");
    assert_eq!(store.publish_key(before), Err(StoreFailure::StalePlan));
    assert!(!store.reserve_key().expect("live").can_provision());
    let command = Remove {
        request: RequestId::new(6).expect("remove"),
        task: receipt.task,
        expected: receipt.control_version,
    };
    let remove = CommitPlan::remove(plan.next(), command).expect("remove");
    let release = CommitPlan::release(remove.next()).expect("no writer");
    store
        .commit(
            Request {
                command: Command::Remove(command),
                ..request
            },
            remove,
        )
        .expect("remove");
    assert!(store.writer.transact(move |db| release_with_files(
        db,
        &release,
        Some(&manifest())
    ))?);
    assert_eq!(store.load_sources(request.scope, receipt.task), Ok(None));
    assert!(!store.reserve_key().expect("released").can_provision());
    store.close()?;
    let reopened = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(reopened.active_key(), Ok(None));
    let next = reopened.reserve_key().expect("released");
    assert!(!next.can_provision());
    assert_eq!(reopened.publish_key(next), Ok(()));
    assert_eq!(
        reopened.commit_sourced_files(
            request.clone(),
            plan.clone(),
            manifest(),
            sources(owner(request, &plan), 1, 3),
            None,
        ),
        Ok(receipt)
    );
    reopened.close()
}

#[test]
fn metadata_alone_also_blocks_new_replay_material() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    store
        .commit_files(request.clone(), plan.clone(), manifest(), None)
        .expect("bare");
    let before = store.reserve_key().expect("empty");
    assert!(before.can_provision());
    let attempt = CreateAttempt {
        execution: plan.next().execution(),
        number: Attempt::new(1).expect("first"),
    };
    let dispatch = CommitPlan::dispatch(plan.next(), attempt).expect("dispatch");
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("binding"),
    };
    let bind = CommitPlan::bind(dispatch.next(), binding).expect("bind");
    let task = Box::new(bind.next().clone());
    store
        .writer
        .transact(move |db| dispatch_files(db, &dispatch, &manifest(), None))?;
    store.commit_transition(store.history(), bind)?;
    let identity = owner(request.clone(), &plan);
    let manifest_id = ManifestId::new(1).expect("manifest");
    let layout = FileManifest::new(
        manifest_id,
        4,
        &[LayoutEntry::Payload {
            file_id: FileId::new(1).expect("file"),
            bytes: 4,
        }],
    )
    .expect("layout");
    let input = MetadataInput::new(binding, identity.source, layout).expect("input");
    let entry = SealedEntry::new(SourceKind::Tracker, 0, vec![1]).expect("entry");
    let batch = SealedSources::new(identity, [2; 32], vec![entry]).expect("batch");
    let sealed = SealedMetadata::new(manifest_id, batch).expect("metadata");
    let supplement =
        MetadataPlan::supplement(request.scope, root(), task, input, sealed).expect("fresh");
    assert_eq!(store.commit_metadata_sources(supplement), Ok(()));
    assert_eq!(store.publish_key(before), Err(StoreFailure::StalePlan));
    store.close()?;
    let reopened = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        reopened.load_sources(request.scope, identity.task),
        Ok(None)
    );
    assert!(
        reopened
            .load_metadata_sources(request.scope, identity.task)
            .expect("read")
            .is_some()
    );
    assert_eq!(reopened.active_key(), Ok(None));
    assert!(!reopened.reserve_key().expect("retained").can_provision());
    reopened.close()
}
