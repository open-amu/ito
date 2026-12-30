//! A WAL hook fails after the commit becomes visible to the independent
//! reader. Block only the writer's subsequent readback to force cleanup.

use super::*;
use crate::{SqliteStore, reader::Reader, watch, writer};
use ito_ports::{
    clock::Clock,
    control::{ControlStore, Proposal},
};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization, Wal};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        100
    }
}

struct Profile {
    store: SqliteStore,
    inspector: Connection,
    proposal: Proposal,
    blocked: Arc<AtomicBool>,
    lose_commit: Arc<AtomicBool>,
    _directory: crate::fixture::TempDir,
}

impl Profile {
    fn open(stop: bool, block_readback: bool) -> Result<Self> {
        let directory = crate::fixture::tempdir()?;
        let path = directory.path().join("profile.db");
        let profile = ProfileId::new(1).expect("profile");
        let epoch = StoreEpoch::new(1).expect("history");
        let history = History { profile, epoch };
        let owner = writer::lock(&path)?;
        let mut db = open::writer(&path, OpenMode::Create { profile, epoch })?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("../fixtures/pending_selection.sql"))?;
        if stop {
            remove(&tx)?;
        }
        tx.commit()?;
        let binding = task(&db).writers().bindings().next().expect("bound");
        let proposal = verify_action(&db, history, binding)?;

        let blocked = Arc::new(AtomicBool::new(false));
        let fail_reads = Arc::clone(&blocked);
        db.authorizer(Some(move |context: AuthContext<'_>| {
            if matches!(
                context.action,
                AuthAction::Read {
                    table_name: "store_meta",
                    ..
                }
            ) && fail_reads.load(Ordering::Acquire)
            {
                return Authorization::Deny;
            }
            Authorization::Allow
        }))?;
        let fail_reads = Arc::clone(&blocked);
        let lose_commit = Arc::new(AtomicBool::new(true));
        let injected = Arc::clone(&lose_commit);
        db.wal_hook(Some(move |_: &mut Wal, _| {
            if injected.swap(false, Ordering::AcqRel) {
                fail_reads.store(block_readback, Ordering::Release);
                return Err(lost());
            }
            Ok(())
        }))?;
        let clock: Arc<dyn Clock + Send + Sync> = Arc::new(FixedClock);
        let watch = watch::Signal::default();
        let owner = Arc::new(owner);
        let reader = Reader::new(open::reader(&path)?, Arc::clone(&owner));
        let backup_reader = Reader::new(open::reader(&path)?, owner);
        let writer =
            writer::Writer::start(WriteConnection::new(db)?, watch.clone(), clock.clone())?;
        let store = SqliteStore {
            writer,
            backup_reader,
            reader,
            clock,
            watch,
            spans: crate::playback::Spans::default(),
            decision: crate::playback::Decision::default(),
            previous_clean: true,
            process: None,
            history,
        };
        Ok(Self {
            store,
            inspector: open::reader(&path)?,
            proposal,
            blocked,
            lose_commit,
            _directory: directory,
        })
    }

    fn grant(&self) -> std::result::Result<Action, StoreFailure> {
        let proposal = self.proposal;
        let history = self.store.history;
        if let ActionKind::Select(key) = proposal.kind() {
            let (_, base, payloads) =
                crate::selection::files(&self.inspector, proposal.binding(), key)?;
            return self
                .store
                .grant_control(history, proposal, Some((base, payloads)));
        }
        self.store.begin_control(history, proposal)
    }

    fn snapshot(&self) -> std::result::Result<Option<Pending>, StoreFailure> {
        Ok(self
            .store
            .control_snapshot(self.store.history, self.proposal.binding())?
            .pending)
    }

    fn first_delivery(&self) -> Result<String> {
        Ok(self.inspector.query_row(
            "SELECT state FROM control_actions WHERE control_id=1",
            [],
            |row| row.get(0),
        )?)
    }
}

#[test]
fn a_failed_wal_callback_cannot_hide_a_durable_selection_or_stop_from_its_owner() -> Result<()> {
    for stop in [false, true] {
        let profile = Profile::open(stop, false)?;
        let action = profile.grant().expect("verified send right");
        assert_eq!(action.id.get(), 1);
        assert_eq!(action.kind, profile.proposal.kind());
        assert_eq!(profile.first_delivery()?, "dispatching");
        assert_eq!(profile.snapshot(), Ok(Some(Pending::Dispatching)));
        assert_eq!(profile.grant(), Err(StoreFailure::StalePlan));
        assert_eq!(count(&profile.inspector, "control_actions"), 1);
        assert_eq!(count(&profile.inspector, "events"), 0);
        profile.store.close()?;
    }
    Ok(())
}

#[test]
fn an_unpublished_key_is_retired_before_the_next_snapshot_even_when_cleanup_needs_a_retry()
-> Result<()> {
    for stop in [false, true] {
        let profile = Profile::open(stop, true)?;
        let before = task(&profile.inspector);
        let generation = profile.store.writer.idle_generation().expect("idle");
        assert_eq!(profile.grant(), Err(StoreFailure::OutcomeUnknown));
        assert_ne!(profile.store.writer.idle_generation(), Some(generation));
        assert!(profile.blocked.load(Ordering::Acquire));
        assert_eq!(profile.first_delivery()?, "dispatching");
        assert_eq!(profile.snapshot(), Err(StoreFailure::Unavailable));
        assert_eq!(profile.grant(), Err(StoreFailure::Unavailable));
        assert_eq!(profile.first_delivery()?, "dispatching");

        profile.blocked.store(false, Ordering::Release);
        assert_eq!(profile.snapshot(), Ok(None));
        assert_eq!(profile.first_delivery()?, "unpublished");
        if stop {
            let ready: bool = profile.inspector.query_row(
                "SELECT state='ready' AND result IS NULL FROM outbox WHERE kind='stop'",
                [],
                |row| row.get(0),
            )?;
            assert!(ready);
        }
        assert_eq!(count(&profile.inspector, "control_actions"), 1);
        assert_eq!(count(&profile.inspector, "events"), 0);
        assert_eq!(count(&profile.inspector, "payload_claims"), 1);
        assert_eq!(task(&profile.inspector), before);
        let fresh = profile.grant().expect("new key after proven non-send");
        assert_eq!(fresh.id.get(), 2);
        assert_eq!(profile.snapshot(), Ok(Some(Pending::Dispatching)));
        assert_eq!(count(&profile.inspector, "control_actions"), 2);
        assert_eq!(profile.first_delivery()?, "unpublished");
        profile.store.close()?;
    }
    Ok(())
}

#[test]
fn losing_the_cleanup_commit_reply_cannot_retire_the_next_workers_key() -> Result<()> {
    for stop in [false, true] {
        let profile = Profile::open(stop, true)?;
        assert_eq!(profile.grant(), Err(StoreFailure::OutcomeUnknown));
        profile.blocked.store(false, Ordering::Release);
        profile.lose_commit.store(true, Ordering::Release);
        assert_eq!(profile.grant(), Err(StoreFailure::Unavailable));
        assert_eq!(profile.first_delivery()?, "unpublished");
        assert_eq!(count(&profile.inspector, "control_actions"), 1);
        profile.blocked.store(false, Ordering::Release);
        assert_eq!(profile.grant().expect("fresh grant").id.get(), 2);
        assert_eq!(profile.snapshot(), Ok(Some(Pending::Dispatching)));
        assert_eq!(count(&profile.inspector, "events"), 0);
        profile.store.close()?;
    }
    Ok(())
}
