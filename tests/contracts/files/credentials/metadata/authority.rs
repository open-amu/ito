//! Metadata verification belongs to the host. The store still binds the
//! resulting credentials to the current authorization, writer and output.

use super::*;
use ito_ports::{
    files::MAX_SLOTS,
    sources::{MAX_SOURCES, MetadataAdmission, MetadataPlan, SourceVault},
};

#[test]
fn an_unrelated_scope_binding_source_or_directory_cannot_reach_the_profile_key() {
    let (db, host, client, _dir, root) = setup();
    let (first, _) = accepted(&host, client, &root);
    let (_writer, binding) = bind(&host, client, &root, first);
    let second = host.client(2);
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    let register = |scope, root: &Root, input| {
        host.files(root)
            .sources(&vault)
            .supplement(scope, input, &trackers(SECRET))
    };
    let valid = input(binding, manifest(4, 9));
    let other = tempfile::tempdir().expect("other root");
    let wrong_root = Root::register(other.path(), host.history.profile).expect("registered");
    let absent = Binding {
        id: BindingId::new(13).expect("wrong writer"),
        ..binding
    };
    let wrong_source =
        MetadataInput::new(binding, SourceId::new(3).expect("wrong"), manifest(4, 9))
            .expect("shape");
    let totals = db.totals();
    assert_eq!(
        register(second.scope, &root, valid.clone()),
        Err(failure(StoreFailure::Unauthorized))
    );
    assert_eq!(
        register(client.scope, &wrong_root, valid.clone()),
        Err(failure(StoreFailure::Unauthorized))
    );
    for wrong in [wrong_source, input(absent, manifest(4, 9))] {
        assert_eq!(
            register(client.scope, &root, wrong),
            Err(failure(StoreFailure::UnmatchedBinding))
        );
    }
    assert_eq!(
        register(client.scope, &root, valid.clone()),
        Err(UNAVAILABLE)
    );
    assert_eq!(metadata(&host, client, first), None);
    vault.provision().expect("available");
    register(client.scope, &root, valid.clone()).expect("accepted");
    assert_eq!(metadata(&host, second, first), None);
    host.store.revoke(client.scope.principal).expect("revoke");
    assert_eq!(
        register(client.scope, &root, valid),
        Err(failure(StoreFailure::Unauthorized))
    );
    assert_eq!(
        host.store.load_metadata_sources(client.scope, first.task),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(db.totals(), totals);
}

#[test]
fn the_second_batch_has_its_own_slot_limit_and_cannot_supply_explicit_peers() {
    let (_db, host, client, _dir, root) = setup();
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    vault.provision().expect("fresh profile");
    let files = host.files(&root);
    let sources = files.sources(&vault);
    let first = sources
        .create(client.create(1, 2, 3), &targets(), &trackers(SECRET))
        .expect("initial");
    let (_writer, binding) = bind(&host, client, &root, first);
    let mut slots = vec![LayoutEntry::Padding { bytes: 1 }; MAX_SLOTS];
    slots[0] = LayoutEntry::Payload {
        file_id: FileId::new(1).expect("file"),
        bytes: 1,
    };
    let wide = |slots: &[LayoutEntry]| {
        FileManifest::new(ManifestId::new(7).expect("layout"), 4, slots).expect("valid")
    };
    let full = input(binding, wide(&slots));
    slots.push(LayoutEntry::Padding { bytes: 1 });
    assert_eq!(
        MetadataInput::new(binding, SourceId::new(2).expect("source"), wide(&slots)),
        Err(StoreFailure::OutOfRange)
    );
    let submit = |list: &SourceList| sources.supplement(client.scope, full.clone(), list);
    let mut explicit = SourceList::new();
    assert_eq!(
        submit(&explicit),
        Err(SourceAdmissionError::Sources(SourceError::Invalid))
    );
    explicit
        .push(SourceKind::ExplicitPeer, 0, "192.0.2.7:55")
        .expect("magnet input");
    assert_eq!(
        submit(&explicit),
        Err(SourceAdmissionError::Sources(SourceError::Invalid))
    );
    let mut list = SourceList::new();
    for n in 0..MAX_SOURCES {
        let kind = match n % 3 {
            0 => SourceKind::Tracker,
            1 => SourceKind::HttpSeed,
            _ => SourceKind::WebSeed,
        };
        list.push(kind, 0, &format!("https://sources.example/{n}"))
            .expect("full batch");
    }
    assert_eq!(
        list.push(SourceKind::Tracker, 0, "https://extra.example/"),
        Err(SourceError::Limit)
    );
    submit(&list).expect("maximum");
    let stored = metadata(&host, client, first).expect("saved");
    assert_eq!(stored.sources().entries().len(), MAX_SOURCES);
    vault.verify_metadata(&stored).expect("authenticated");
}

#[test]
fn delayed_plans_recheck_the_snapshot_grant_and_winning_list_atomically() {
    let (db, host, client, _dir, root) = setup();
    let (first, _) = accepted(&host, client, &root);
    let (_writer, binding) = bind(&host, client, &root, first);
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    vault.provision().expect("fresh profile");
    let input = input(binding, manifest(4, 9));
    let owner = input.owner(client.scope.profile);
    let root_id = root.identity().expect("root");
    let layout = input.manifest().manifest_id();
    let prepare = |list: SourceList| {
        let MetadataAdmission::Fresh(expected) = host
            .store
            .prepare_metadata(client.scope, root_id, &input)
            .expect("checked")
        else {
            panic!("no batch yet")
        };
        let tag = vault.metadata_tag(owner, layout, &list).expect("tag");
        let sealed = vault.seal_sources(owner, &list, tag).expect("sealed");
        MetadataPlan::supplement(
            client.scope,
            root_id,
            expected,
            input.clone(),
            SealedMetadata::new(layout, sealed).expect("metadata"),
        )
        .expect("checked plan")
    };
    let commit = |plan| host.store.commit_metadata_sources(plan);
    let stale = prepare(trackers(SECRET));
    host.service
        .submit(client.pause(3, first.task, first.control_version))
        .expect("pause");
    assert_eq!(commit(stale), Err(StoreFailure::StalePlan));
    assert_eq!(metadata(&host, client, first), None);
    let same = prepare(trackers(SECRET));
    let other = prepare(trackers("changed"));
    let revoked = prepare(trackers(SECRET));
    let totals = db.totals();
    commit(prepare(trackers(SECRET))).expect("winner");
    let sealed = metadata(&host, client, first);
    assert_eq!(commit(same), Ok(()));
    assert_eq!(commit(other), Err(StoreFailure::RequestConflict));
    assert_eq!(metadata(&host, client, first), sealed);
    host.store.revoke(client.scope.principal).expect("revoke");
    assert_eq!(commit(revoked), Err(StoreFailure::Unauthorized));
    assert_eq!(db.totals(), totals);
}
