//! A successful decision belongs to the exact caller and committed state
//! of one live store. Exercise only the public authorization boundary.

use super::*;
use ito_ports::{
    acceptance::{Authorization, Scope},
    store::{ProfileId, StoreEpoch},
};

#[test]
fn a_warmed_grant_rejects_a_different_scope_for_the_same_principal_and_task() {
    let t = Trial::new();
    let active = playing(&t);
    let owner = t.client.scope;
    let snapshot = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let foreign = Scope {
        profile: ProfileId::new(99).expect("another profile"),
        ..owner
    };
    let history = Scope {
        epoch: StoreEpoch::new(8).expect("another history"),
        ..owner
    };
    let future = Scope {
        authorization: Authorization::new(2).expect("unissued grant"),
        ..owner
    };
    let check = |scope| t.host.store.recheck_playback(scope, active);
    for (scope, failure) in [
        (foreign, Unauthorized),
        (history, WrongEpoch),
        (future, Unauthorized),
    ] {
        assert_eq!(check(owner), Ok(()));
        assert_eq!(check(scope), Err(failure));
    }
    assert_eq!(check(owner), Ok(()));
    assert_eq!(t.snapshot(), snapshot);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
}

#[test]
fn an_independent_commit_blocks_or_restores_playback_on_the_very_next_recheck() {
    let t = Trial::new();
    let active = playing(&t);
    let snapshot = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let mut injector = rusqlite::Connection::open(t.db.path()).expect("injector");
    let check = || t.host.store.recheck_playback(t.client.scope, active);
    assert_eq!(check(), Ok(()));
    // Both changes bypass the store writer. Only committed barrier values
    // may affect delivery, without an intervening read or new grant.
    for (verified, before, after) in [
        (false, Ok(()), Err(RecoveryRequired)),
        (true, Err(RecoveryRequired), Ok(())),
    ] {
        let tx = injector.transaction().expect("independent transaction");
        let changed = tx
            .execute(
                "UPDATE recovery_barrier SET verified=?1 WHERE verified<>?1",
                [verified],
            )
            .expect("change barrier");
        assert_eq!(changed, 1);
        assert_eq!(check(), before);
        tx.commit().expect("publish barrier");
        assert_eq!(check(), after);
    }
    assert_eq!(t.snapshot(), snapshot);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
}

#[test]
fn closing_the_store_rejects_a_warmed_recheck_even_while_the_handle_survives() {
    let t = Trial::new();
    let active = playing(&t);
    let totals = t.db.totals();
    let counts = t.counts();
    let check = || t.host.store.recheck_playback(t.client.scope, active);
    assert_eq!(check(), Ok(()));
    t.host.store.close().expect("close");
    assert_eq!(check(), Err(StoreFailure::Closed));
    assert_eq!(
        grant(&t, active.selection, active.file.file_id()),
        Err(StoreFailure::Closed)
    );
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
}
