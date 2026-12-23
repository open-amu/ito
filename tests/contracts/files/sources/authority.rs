//! Reusing a source ID across tasks does not transfer ownership. Each
//! credential call may outlive a grant, including during an exact replay.

use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[test]
fn the_same_source_and_request_ids_do_not_share_credentials_across_owners() {
    let (db, host, first, _dir, root) = setup();
    let second = host.client(2);
    let vault = Vault::default();
    let a = create(&host, first, &root, &vault);
    let b = host
        .files(&root)
        .sources(&vault)
        .create(second.create(1, 2, 4), &targets(), &sources())
        .expect("other task");
    assert_ne!(a.task, b.task);
    assert_eq!(source_counts(&db), (2, 6));
    let left = load(&host, first, a.task);
    let right = load(&host, second, b.task);
    assert_ne!(left.tag(), right.tag());
    vault.verify(&left, &sources());
    vault.verify(&right, &sources());
    for (client, foreign) in [(first, b.task), (second, a.task)] {
        assert!(
            host.store
                .load_sources(client.scope, foreign)
                .expect("hidden")
                .is_none()
        );
    }

    host.store.revoke(first.scope.principal).expect("revoke");
    assert!(matches!(
        host.store.load_sources(first.scope, a.task),
        Err(StoreFailure::Unauthorized)
    ));
    let unused = Vault::with_gate(|_| panic!("revoked key access"));
    for request in [first.create(1, 2, 3), first.create(2, 2, 5)] {
        assert_eq!(
            host.files(&root)
                .sources(&unused)
                .create(request, &targets(), &sources()),
            Err(storage(StoreFailure::Unauthorized))
        );
    }
    let fresh = host.client(1);
    vault.verify(&load(&host, fresh, a.task), &sources());
    vault.verify(&load(&host, second, b.task), &sources());
}

#[test]
fn revoking_a_grant_inside_the_vault_prevents_acceptance_and_receipt_replay() {
    for revoke_at in [Step::Seal(2), Step::Tag] {
        let (db, host, client, dir, root) = setup();
        let store = host.store.clone();
        let armed = Arc::new(AtomicBool::new(false));
        let trigger = armed.clone();
        let vault = Vault::with_gate(move |step| {
            if step == revoke_at && trigger.swap(false, Ordering::SeqCst) {
                store
                    .revoke(client.scope.principal)
                    .expect("withdraw during call");
            }
            Ok(())
        });
        if revoke_at == Step::Tag {
            create(&host, client, &root, &vault);
        }
        let before = db.totals();
        let groups = fs::read_dir(dir.path()).expect("original root").count();
        let sealed = source_counts(&db);
        armed.store(true, Ordering::SeqCst);
        assert_eq!(
            host.files(&root).sources(&vault).create(
                client.create(1, 2, 3),
                &targets(),
                &sources()
            ),
            Err(storage(StoreFailure::Unauthorized))
        );
        assert!(!armed.load(Ordering::SeqCst));
        assert_eq!(db.totals(), before);
        assert_eq!(source_counts(&db), sealed);
        assert_eq!(
            fs::read_dir(dir.path()).expect("revoked root").count(),
            groups
        );
    }
}
