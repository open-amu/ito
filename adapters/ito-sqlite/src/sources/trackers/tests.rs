//! Exercise the exact point between the immutable command and its event.
//! Every failure must leave the preceding effective set usable.

mod acceptance;
mod damage;
mod fixture;
mod interruption;
use crate::{Result, SqliteStore, StoreError, sources};
use fixture::*;
use ito_ports::{
    acceptance::{AcceptanceStore, Command, PrincipalId, Remove, Request},
    files::FileStore,
    sources::{
        MAX_CIPHERTEXT_BYTES, MAX_SOURCES, SealedEntry, SealedSources, SourceKind, SourceStore,
        TrackerBatch,
    },
    store::CommitPlan,
};

#[test]
fn replacement_then_clear_never_falls_back_to_creation_credentials() -> Result<()> {
    let (_dir, store, scope, owner) = create(true)?;
    let original = sealed(owner, 1);
    let next = sealed(owner, 2);
    let load = || store.load_sources(scope, owner.task);
    assert_eq!(load(), Ok(Some(original)));
    edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    assert_eq!(
        store.read(|db| sources::tracker_batch(db, owner.task))?,
        TrackerBatch::of(Some(&next))
    );
    assert_eq!(load(), Ok(Some(next)));
    edit(&store, scope, owner.task, None)?;
    assert_eq!(load(), Ok(None));
    store.read(sources::validate_edits)?;
    assert_eq!(
        store.read(|db| sources::tracker_batch(db, owner.task))?,
        TrackerBatch::of(None)
    );
    assert_eq!(
        store.verify_source_replay(
            scope,
            owner,
            &[1; 32],
            &[(ito_ports::sources::SourceKind::Tracker, 1)]
        ),
        Ok(())
    );
    assert!(store.read(|db| Ok(!db.prepare("SELECT 1 FROM tracker_sources")?.exists([])?))?);
    edit(&store, scope, owner.task, Some(sealed(owner, 3)))?;
    assert_eq!(load(), Ok(Some(sealed(owner, 3))));
    store.close()
}

#[test]
fn a_wrong_owner_or_batch_rolls_back_the_new_receipt_and_current_rows() -> Result<()> {
    let (_dir, store, scope, owner) = create(false)?;
    let reserved = store.reserve_key().expect("initial provision");
    assert!(reserved.can_provision());
    edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    assert_eq!(
        store.publish_key(reserved),
        Err(ito_ports::store::StoreFailure::StalePlan)
    );
    let mut other = owner;
    other.source = ito_domain::SourceId::new(99).expect("foreign source");
    assert!(matches!(
        edit(&store, scope, owner.task, Some(sealed(other, 3))),
        Err(StoreError::InvalidPlan)
    ));
    assert!(matches!(
        store.writer.transact(move |db| {
            let receipt = prepare(db, scope, owner.task, Some(&sealed(owner, 3)))?;
            sources::edit_trackers(db, scope, receipt, Some(&sealed(owner, 4)))
        }),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 2)))
    );
    edit(&store, scope, owner.task, None)?;
    assert!(
        !store
            .reserve_key()
            .expect("cannot forget replay key")
            .can_provision()
    );
    store.close()
}

#[test]
fn a_full_batch_survives_close_but_an_earlier_receipt_cannot_restore_it() -> Result<()> {
    let (dir, store, scope, owner) = create(true)?;
    let full = move || {
        let entries = (0..MAX_SOURCES)
            .map(|ordinal| {
                SealedEntry::new(
                    SourceKind::Tracker,
                    u16::try_from(ordinal).expect("tier"),
                    vec![4; MAX_CIPHERTEXT_BYTES],
                )
                .expect("entry")
            })
            .collect();
        SealedSources::new(owner, [4; 32], entries).expect("full")
    };
    let receipt = edit(&store, scope, owner.task, Some(full()))?;
    store.close()?;
    let path = dir.path().join("edits.db");
    let store = SqliteStore::open(&path, None, Time)?;
    assert_eq!(store.load_sources(scope, owner.task), Ok(Some(full())));
    edit(&store, scope, owner.task, None)?;
    assert!(matches!(
        store
            .writer
            .transact(move |db| sources::edit_trackers(db, scope, receipt, Some(&full()))),
        Err(StoreError::InvalidPlan)
    ));
    store.close()?;
    let store = SqliteStore::open(&path, None, Time)?;
    assert_eq!(store.load_sources(scope, owner.task), Ok(None));
    store.close()
}

#[test]
fn a_foreign_principal_and_a_changed_non_tracker_role_are_refused() -> Result<()> {
    let (_dir, store, scope, owner) = create(true)?;
    let other = store.authorize(PrincipalId::new(2).expect("other"))?;
    assert!(matches!(
        store.writer.transact(move |db| {
            let receipt = prepare(db, scope, owner.task, None)?;
            sources::edit_trackers(db, other, receipt, None)
        }),
        Err(StoreError::Unauthorized)
    ));
    let seed = SealedEntry::new(SourceKind::WebSeed, 0, vec![3; 20]).expect("seed");
    let extra = SealedSources::new(owner, [3; 32], vec![seed]).expect("set");
    assert!(matches!(
        edit(&store, scope, owner.task, Some(extra)),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(store.load_sources(other, owner.task), Ok(None));
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 1)))
    );
    store.close()
}

#[test]
fn removing_the_final_tracker_preserves_every_other_role_in_order() -> Result<()> {
    fn mixed(owner: ito_ports::sources::SourceBinding, tag: u8) -> SealedSources {
        let mut entries = vec![
            SealedEntry::new(SourceKind::WebSeed, 0, vec![tag; 20]).expect("seed"),
            SealedEntry::new(SourceKind::ExplicitPeer, 0, vec![tag; 20]).expect("peer"),
        ];
        if tag == 1 {
            entries.insert(
                1,
                SealedEntry::new(SourceKind::Tracker, 2, vec![tag; 20]).expect("tracker"),
            );
        } else if tag == 2 {
            entries.reverse();
        }
        SealedSources::new(owner, [tag; 32], entries).expect("roles")
    }
    let (_dir, store, scope, owner) = admit(Some(mixed))?;
    assert!(matches!(
        edit(&store, scope, owner.task, None),
        Err(StoreError::InvalidPlan)
    ));
    assert!(matches!(
        edit(&store, scope, owner.task, Some(mixed(owner, 2))),
        Err(StoreError::InvalidPlan)
    ));
    edit(&store, scope, owner.task, Some(mixed(owner, 3)))?;
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(mixed(owner, 3)))
    );
    store.close()
}

#[test]
fn release_retires_both_batches_and_preserves_only_creation_replay() -> Result<()> {
    let (dir, store, scope, owner) = create(true)?;
    let receipt = edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    let current = store
        .read(|db| crate::projection::task(db, owner.task))?
        .expect("current");
    let command = Remove {
        request: ito_domain::RequestId::new(3).expect("remove"),
        task: owner.task,
        expected: receipt.control_version,
    };
    let remove = CommitPlan::remove(&current, command).expect("remove");
    let removed = remove.next().clone();
    store
        .commit(
            Request {
                scope,
                window: receipt.window,
                command: Command::Remove(command),
            },
            remove,
        )
        .expect("remove");
    let release = || {
        let release = CommitPlan::release(&removed).expect("release");
        let manifest = store
            .manifest(store.history(), owner.task)
            .expect("manifest");
        store
            .writer
            .transact(move |db| crate::commit::release_with_files(db, &release, Some(&manifest)))
    };
    let db = rusqlite::Connection::open(dir.path().join("edits.db"))?;
    db.execute_batch(
        "CREATE TRIGGER kept_source BEFORE DELETE ON tracker_sources
         BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert!(matches!(release(), Err(StoreError::Corrupt)));
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 2)))
    );
    db.execute_batch("DROP TRIGGER kept_source;")?;
    drop(db);
    assert!(release()?);
    store.close()?;
    let store = SqliteStore::open(&dir.path().join("edits.db"), None, Time)?;
    assert_eq!(store.load_sources(scope, owner.task), Ok(None));
    assert_eq!(
        store.read(|db| sources::tracker_batch(db, owner.task))?,
        TrackerBatch::of(None)
    );
    assert!(store.read(|db| {
        Ok(!db
            .prepare(
                "SELECT 1 FROM tracker_sources UNION ALL
                 SELECT 1 FROM network_sources WHERE ciphertext IS NOT NULL",
            )?
            .exists([])?)
    })?);
    assert_eq!(
        store.verify_source_replay(scope, owner, &[1; 32], &[(SourceKind::Tracker, 1)]),
        Ok(())
    );
    store.close()
}
