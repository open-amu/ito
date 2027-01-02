//! Serialized additions can replace only their own principal's abandoned
//! reservation. Independent creates survive until commit or window expiry.

use super::*;
use ito_ports::acceptance::WindowId;

mod damage;

fn request(scope: Scope, window: WindowId) -> Request {
    let key = window.request_id().expect("internal request");
    let create = Create {
        request: key,
        download: Download {
            source: SourceId::new(key.get()).expect("source"),
            output: OutputId::new(key.get()).expect("output"),
        },
    };
    Request {
        scope,
        window,
        command: Command::Create(create),
    }
}

fn issue(store: &SqliteStore, scope: Scope) -> Request {
    request(scope, store.add_window(scope, None).expect("window"))
}

fn reserve(store: &SqliteStore, request: Request) -> CommitPlan {
    let Command::Create(create) = request.command else {
        unreachable!("create")
    };
    let Admission::Create {
        task, execution, ..
    } = store
        .prepare_files(
            request,
            root(),
            vec![target()],
            Some(named("Album").content_id()),
        )
        .expect("the abandoned add must leave room for its replacement")
    else {
        panic!("no reservation")
    };
    CommitPlan::create(
        create,
        Assignment {
            task,
            execution,
            session: Session {
                instance: InstanceId::new(execution.get()).expect("instance"),
                epoch: InstanceEpoch::new(1).expect("session"),
            },
        },
    )
    .with_initial(initial(Start::Paused))
    .expect("with choice")
}

fn submit(
    store: &SqliteStore,
    request: Request,
    plan: CommitPlan,
    item: Payload,
) -> Result<Receipt> {
    store.writer.transact(move |db| {
        let mut files = manifest();
        let id = u128::from(request.scope.principal.get());
        files.container = FileIdentity::new(100 + id).expect("container");
        files.artifacts[0].identity = FileIdentity::new(200 + id).expect("boundary");
        let group = ManagedFiles {
            manifest: &files,
            sources: None,
            metainfo: Some(&crate::sources::metainfo::Record::new(named("Album"))),
            payloads: Some(&[item]),
        };
        accept_with_files(db, &FixedClock, request, &plan, Some(group))
    })
}

fn superseded(store: &SqliteStore, previous: Request, held: CommitPlan) {
    assert_eq!(
        store.prepare_files(
            previous.clone(),
            root(),
            vec![target()],
            Some(named("Album").content_id())
        ),
        Err(StoreFailure::RequestExpired)
    );
    assert!(matches!(
        submit(store, previous.clone(), held, payload(1, "Album/a")),
        Err(StoreError::RequestExpired)
    ));
    assert_eq!(
        store.receipt(previous.scope, previous.command.id()),
        Ok(None)
    );
}

#[test]
fn a_failed_add_yields_its_slot_without_retiring_an_independent_create_or_another_principal()
-> Result<()> {
    let (directory, mode, independent, original_plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let scope = independent.scope;
    store.set_reservation_limit(scope.principal, Some(2))?;
    let first = issue(&store, scope);
    let failed = reserve(&store, first.clone());
    let mut incomplete = payload(1, "Album/a");
    incomplete.saved = None;
    assert!(matches!(
        submit(&store, first.clone(), failed.clone(), incomplete),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(store.receipt(scope, first.command.id()), Ok(None));
    let sibling = store.authorize(PrincipalId::new(9).expect("other"))?;
    let other = issue(&store, sibling);
    let other_plan = reserve(&store, other.clone());
    assert_eq!(
        store.add_window(scope, Some(first.window)),
        Ok(first.window)
    );
    assert_eq!(reserve(&store, first.clone()).next(), failed.next());
    assert_eq!(
        store.prepare(request(scope, independent.window)),
        Err(StoreFailure::QuotaExceeded)
    );
    let second = issue(&store, scope);
    assert_ne!(second.window, first.window);
    let replacement = reserve(&store, second.clone());
    assert_ne!(failed.next().execution(), replacement.next().execution());
    superseded(&store, first.clone(), failed);
    let fresh = request(
        scope,
        store
            .add_window(scope, Some(first.window))
            .expect("superseded retry"),
    );
    assert_ne!(fresh.window, second.window);
    assert_ne!(fresh.window, first.window);
    let winner = reserve(&store, fresh.clone());
    assert_ne!(winner.next().execution(), replacement.next().execution());
    superseded(&store, second, replacement);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.add_window(scope, Some(fresh.window)),
        Ok(fresh.window)
    );
    assert_eq!(
        store.add_window(sibling, Some(other.window)),
        Ok(other.window)
    );
    assert_eq!(
        store.prepare(request(scope, independent.window)),
        Err(StoreFailure::QuotaExceeded)
    );
    let kept = submit(&store, fresh.clone(), winner.clone(), payload(1, "Album/a"))?;
    assert_eq!(kept.task, winner.next().execution().task);
    original(&store, fresh.clone(), Start::Paused, kept);
    let expected = original_plan.next().execution();
    let bare = store
        .commit(independent.clone(), original_plan)
        .expect("independent create");
    assert_eq!(bare.task, expected.task);
    let mut sibling_file = payload(1, "Album (1)/a");
    sibling_file.artifact.identity = FileIdentity::new(88).expect("other payload");
    sibling_file.saved.as_mut().expect("new object").identity = sibling_file.artifact.identity;
    let sibling_receipt = submit(&store, other.clone(), other_plan.clone(), sibling_file)?;
    assert_eq!(sibling_receipt.task, other_plan.next().execution().task);
    original(&store, other.clone(), Start::Paused, sibling_receipt);
    assert_ne!(
        store
            .add_window(scope, Some(fresh.window))
            .expect("next addition"),
        fresh.window
    );
    original(&store, fresh.clone(), Start::Paused, kept);
    let db = Connection::open(&path)?;
    assert_acceptance(&db, 3);
    assert!(
        !db.prepare("SELECT 1 FROM identity_reservations")?
            .exists([])?
    );
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.receipt(scope, independent.command.id()),
        Ok(Some(bare))
    );
    original(&store, fresh, Start::Paused, kept);
    original(&store, other, Start::Paused, sibling_receipt);
    store.close()
}
