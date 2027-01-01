//! An unbounded direction must survive publication, a missed readback and
//! reopening without widening the opposite direction or changing the writer.

use super::*;
use crate::{
    Result, StoreError,
    network::{
        self,
        tests::validation::{inject, rejected},
    },
    open::writer,
};
use ito_ports::network::{NetworkPhase, NetworkStage};
use std::num::NonZeroU8;

fn rates(download: Option<u32>, upload: Option<u32>) -> NetworkSettings {
    let caps = [OutboundTcp, Dht].into();
    NetworkSettings::new(
        caps,
        NetworkLimits::new(Some(12), download, upload).expect("valid"),
    )
    .expect("peer route")
}

fn configure_pair(store: &SqliteStore, limits: NetworkSettings) {
    let current = store.network_policy(original()).expect("current");
    let plan = NetworkPlan::configure_shared(
        original(),
        &current,
        limits,
        NetworkConditions::default(),
        NonZeroU8::new(2).expect("pair"),
    )
    .expect("settings")
    .expect("new version");
    store.commit_network(&plan).expect("pair");
}

fn share(download: Option<u32>, upload: Option<u32>) -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, Dht].into(),
        NetworkLimits::new(Some(6), download, upload).expect("allocation"),
    )
    .expect("peer route")
}

#[test]
fn a_finite_activation_cannot_exceed_the_driver_on_an_unbounded_link() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = SqliteStore::open(&dir.path().join("unsafe.db"), create(), FixedClock)?;
    configure_pair(&store, rates(None, None));
    let writer_id = bind(&store, 1);
    let prepared = send(&store, writer_id, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &prepared))
        .expect("prepared");
    store.writer.submit(false, |db| {
        let over = NetworkLimits::MAX_SESSION_RATE + 1;
        for rates in [[over, u32::MAX], [u32::MAX, over]] {
            let sql = "UPDATE network_sessions SET phase='pending',sequence=2,prepared_sequence=1,
                   stage='activate',session_mask=target_mask,session_connections=6,
                   session_download=?1,session_upload=?2 WHERE slot='latest'";
            let error = db
                .execute(sql, rates)
                .expect_err("unsafe finite activation");
            assert_eq!(error.to_string(), "unsafe finite rate");
        }
        Ok(())
    })?;
    assert_eq!(activate(&store, &prepared).settings(), share(None, None));
    store.close()
}

#[test]
fn two_unbounded_writers_keep_each_finite_contraction_until_its_replacement_is_published()
-> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("pair.db");
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    configure_pair(&store, rates(None, None));
    let writers = [bind(&store, 1), bind(&store, 2)];
    let prepare = |writer| {
        let sent = send(&store, writer, SourcePrivacy::Public);
        store
            .commit_session(&confirm(&store, &sent))
            .expect("readback");
        sent
    };
    let first = writers.map(prepare);
    for sent in &first {
        assert_eq!(activate(&store, sent).settings(), share(None, None));
    }
    configure_pair(&store, rates(Some(22), None));
    for writer in writers {
        let reduced = prepare(writer);
        assert_eq!(reduced.stage, NetworkStage::Prepare(share(Some(11), None)));
        assert!(!reduced.needs_activation());
    }
    configure_pair(&store, rates(None, Some(34)));
    let reduced = prepare(writers[0]);
    assert_eq!(
        reduced.stage,
        NetworkStage::Prepare(share(Some(11), Some(17)))
    );
    assert!(
        SessionPlan::activate(
            &facts(&store, writers[0]),
            &status(&store, writers[0]),
            &observed(&reduced)
        )
        .is_err()
    );
    let second = prepare(writers[1]);
    assert_eq!(second.stage, reduced.stage);
    let grant = activate(&store, &reduced);
    assert_eq!(grant.settings(), share(None, Some(17)));
    let pending = activation(&store, &second);
    store.commit_session(&pending).expect("durable activation");
    store.close()?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
        assert_eq!(
            store.network_policy(original()).expect("policy").settings(),
            rates(None, Some(34))
        );
        for (index, writer) in writers.into_iter().enumerate() {
            assert_eq!(
                store.network_origin(original(), writer),
                Ok(Some(first[index].clone()))
            );
            let row = status(&store, writer).latest.expect("saved");
            assert_eq!(
                &row.action,
                if index == 0 {
                    &grant
                } else {
                    &pending.next().action
                }
            );
            assert_eq!(row.phase, NetworkPhase::Unverified);
            assert_eq!(row.overlap, NetworkSettings::CLOSED);
        }
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_finite_send_cannot_be_substituted_for_an_unbounded_grant_or_exceed_the_driver() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("wrong.db");
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    configure_pair(&store, rates(None, Some(34)));
    let writer_id = bind(&store, 1);
    let prepared = send(&store, writer_id, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &prepared))
        .expect("prepared");
    activate(&store, &prepared);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    for change in [
        "session_download=1",
        "session_download=NULL",
        "session_download=2147483648",
        "session_download=2147483646",
        "session_upload=4294967295",
        "session_upload=18",
        "download_limit=NULL",
        "upload_limit=4294967295",
        "overlap_download=4294967295",
    ] {
        let sql = format!("UPDATE network_sessions SET {change} WHERE slot='latest'");
        rejected(&db, &sql);
        db.execute_batch("SAVEPOINT damage")?;
        inject(&db, "advance_session_grant", &sql)?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{change}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    network::validate(&db)
}
