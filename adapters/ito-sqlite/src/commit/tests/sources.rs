//! An attachment is permanent at first managed acceptance. File and bare
//! replay paths must never return its receipt for an incomplete request.

mod keys;
mod metainfo;
mod replay;
mod roots;
mod seal;

use super::*;
use ito_ports::{
    files::{Artifact, FileIdentity, FileKind, FileStore, Target},
    sources::{
        MAX_CIPHERTEXT_BYTES, MAX_SOURCES, SealedEntry, SealedSources, SourceBinding, SourceKind,
        SourceStore,
    },
};

fn root() -> FileIdentity {
    FileIdentity::new(9).expect("root")
}

fn target() -> Target {
    Target {
        path: "boundary".into(),
        kind: FileKind::Boundary,
    }
}

fn manifest() -> Manifest {
    Manifest {
        root: root(),
        container: FileIdentity::new(10).expect("container"),
        artifacts: vec![Artifact {
            target: target(),
            key: "boundary".into(),
            identity: FileIdentity::new(11).expect("file"),
        }],
    }
}

fn owner(request: Request, plan: &CommitPlan) -> SourceBinding {
    SourceBinding {
        profile: request.scope.profile,
        task: plan.next().execution().task,
        source: plan.next().download().source,
    }
}

fn sources(binding: SourceBinding, tag: u8, ciphertext: u8) -> SealedSources {
    let entries = [
        (SourceKind::Tracker, 127),
        (SourceKind::WebSeed, 0),
        (SourceKind::HttpSeed, 0),
        (SourceKind::ExplicitPeer, 0),
    ]
    .map(|(kind, tier)| SealedEntry::new(kind, tier, vec![ciphertext]).expect("entry"));
    SealedSources::new(binding, [tag; 32], Vec::from(entries)).expect("set")
}

#[test]
fn managed_replay_binds_the_tag_and_order_but_never_replaces_randomized_ciphertext() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let binding = owner(request.clone(), &plan);
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let prepare = || store.prepare_sourced_files(request.clone(), root(), vec![target()], None);
    let submit = |sealed| {
        store.commit_sourced_files(request.clone(), plan.clone(), manifest(), sealed, None)
    };
    assert!(matches!(prepare(), Ok(Admission::Create {task, ..}) if task == binding.task));
    let receipt = submit(sources(binding, 1, 2)).expect("accept");
    assert_eq!(prepare(), Ok(Admission::Replay(receipt)));
    assert_eq!(submit(sources(binding, 1, 3)), Ok(receipt));
    assert_eq!(
        submit(sources(binding, 2, 2)),
        Err(StoreFailure::RequestConflict)
    );
    let changed = SealedSources::new(
        binding,
        [1; 32],
        vec![
            SealedEntry::new(SourceKind::WebSeed, 0, vec![2]).expect("entry"),
            SealedEntry::new(SourceKind::Tracker, 127, vec![2]).expect("entry"),
            SealedEntry::new(SourceKind::HttpSeed, 0, vec![2]).expect("entry"),
            SealedEntry::new(SourceKind::ExplicitPeer, 0, vec![2]).expect("entry"),
        ],
    )
    .expect("changed order");
    assert_eq!(submit(changed), Err(StoreFailure::RequestConflict));
    assert_eq!(
        store.prepare(request.clone()),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.commit(request.clone(), plan.clone()),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.prepare_files(request.clone(), root(), vec![target()], None),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.commit_files(request.clone(), plan.clone(), manifest(), None),
        Err(StoreFailure::RequestConflict)
    );
    assert_acceptance(&open::reader(&path)?, 1);
    store.close()?;
    let reopened = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        reopened.load_sources(request.scope, binding.task),
        Ok(Some(sources(binding, 1, 2)))
    );
    Ok(())
}

#[test]
fn plain_files_cannot_gain_an_attachment_on_early_or_racing_replay() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let binding = owner(request.clone(), &plan);
    let prepare = || store.prepare_sourced_files(request.clone(), root(), vec![target()], None);
    assert!(matches!(prepare(), Ok(Admission::Create { .. })));
    let receipt = store
        .commit_files(request.clone(), plan.clone(), manifest(), None)
        .expect("plain winner");
    assert_eq!(prepare(), Err(StoreFailure::RequestConflict));
    assert_eq!(
        store.commit_sourced_files(
            request.clone(),
            plan.clone(),
            manifest(),
            sources(binding, 1, 2),
            None
        ),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(store.load_sources(request.scope, binding.task), Ok(None));
    assert_eq!(
        store.commit_files(request, plan, manifest(), None),
        Ok(receipt)
    );
    Ok(())
}

#[test]
fn a_wrong_binding_cannot_consume_a_reservation_or_borrow_a_receipt() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let bound = owner(request.clone(), &plan);
    let wrong = [
        SourceBinding {
            profile: ProfileId::new(99).expect("other"),
            ..bound
        },
        SourceBinding {
            task: TaskId::new(99).expect("other"),
            ..bound
        },
        SourceBinding {
            source: SourceId::new(99).expect("other"),
            ..bound
        },
    ];
    let submit = |binding| {
        store.commit_sourced_files(
            request.clone(),
            plan.clone(),
            manifest(),
            sources(binding, 1, 2),
            None,
        )
    };
    for binding in wrong {
        assert_eq!(submit(binding), Err(StoreFailure::InvalidPlan));
        assert_acceptance(&open::reader(&path)?, 0);
    }
    submit(bound).expect("correct owner");
    for binding in wrong {
        assert_eq!(submit(binding), Err(StoreFailure::RequestConflict));
    }
    Ok(())
}

#[test]
fn a_maximum_set_reopens_in_ordinal_order_only_for_the_authorized_owner() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let binding = owner(request.clone(), &plan);
    let entries = (0..MAX_SOURCES)
        .map(|tier| {
            SealedEntry::new(
                SourceKind::Tracker,
                u16::try_from(tier).expect("tier"),
                vec![u8::try_from(tier).expect("marker"); MAX_CIPHERTEXT_BYTES],
            )
            .expect("entry")
        })
        .collect();
    let sealed = SealedSources::new(binding, [0; 32], entries).expect("maximum set");
    store
        .commit_sourced_files(request.clone(), plan, manifest(), sealed, None)
        .expect("accepted");
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let load = |scope| store.load_sources(scope, binding.task);
    let other = store.authorize(PrincipalId::new(999).expect("other owner"))?;
    assert_eq!(load(other), Ok(None));
    let inherited = load(request.scope).expect("query").expect("owned sources");
    assert_eq!(inherited.entries().len(), MAX_SOURCES);
    for (ordinal, entry) in inherited.entries().iter().enumerate() {
        assert_eq!(usize::from(entry.tier()), ordinal);
        assert_eq!(entry.ciphertext().len(), MAX_CIPHERTEXT_BYTES);
        assert!(
            entry
                .ciphertext()
                .iter()
                .all(|&b| usize::from(b) == ordinal)
        );
    }
    store.revoke(request.scope.principal)?;
    assert_eq!(load(request.scope), Err(StoreFailure::Unauthorized));
    Ok(())
}
