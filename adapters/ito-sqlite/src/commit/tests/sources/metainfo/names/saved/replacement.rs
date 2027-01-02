//! An exclusive repair may replace an object but cannot change the
//! slot, reservation, selected membership or immutable logical claim.

use super::*;
use ito_ports::acceptance::Recheck;
use ito_ports::files::ReplacementStore;
pub(super) mod pins;

#[test]
fn every_current_saved_object_has_an_independent_physical_token() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let first = Choice::first(&store, request, plan);
    first.submit(&store, vec![payload(3, "Album/c")])?;
    let db = Connection::open(&path)?;
    assert!(
        db.prepare("SELECT 1 FROM saved_files WHERE object_token=file_token")?
            .exists([])?
    );
    store.close()
}

fn queue(store: &SqliteStore, request: Request, task: &Task, serial: u64) -> Task {
    let command = Recheck {
        request: RequestId::new(serial).expect("command"),
        task: task.execution().task,
        expected: task.control_version(),
    };
    let plan = CommitPlan::recheck(task, command).expect("queued");
    let ask = Request {
        command: Command::Recheck(command),
        ..request
    };
    let receipt = store.commit(ask.clone(), plan.clone()).expect("requested");
    assert_eq!(store.commit(ask, plan.clone()), Ok(receipt));
    plan.next().clone()
}

#[test]
fn only_a_queued_choice_can_reserve_the_current_group_and_the_unselected_spelling_stays_taken()
-> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let first = Choice::first(&store, request.clone(), plan);
    let previous = payload(3, "Album/c");
    first.submit(&store, vec![previous.clone()])?;
    let one = Choice::choose(request.clone(), first.plan.next(), 7, &[file(1)]);
    let mut current = payload(1, "Album/a");
    // The old c was deleted before a was allocated. Native numbers can
    // be reused. The claims and stamps must still differ.
    current.saved.as_mut().expect("new").inode = previous.saved.as_ref().expect("old").inode;
    one.submit(&store, vec![current.clone()])?;
    let before = one.plan.next();
    assert!(matches!(
        store.replacement_files(request.scope, before),
        Err(StoreFailure::StalePlan)
    ));
    let task = queue(&store, request.clone(), before, 8);
    assert_eq!(
        store.task(request.scope, task.execution().task),
        Ok(Some(task.clone()))
    );
    assert!(matches!(
        store.replacement_files(request.scope, before),
        Err(StoreFailure::StalePlan)
    ));
    let (base, group, reserved) = store
        .replacement_files(request.scope, &task)
        .expect("selected");
    assert!(base == manifest() && group == [current.clone()]);
    assert!(reserved.is_sorted());
    assert_eq!(reserved.len(), 2);
    assert_eq!(reserved, ["Album/a", "Album/c"]);
    assert!(
        one.listing(&store).expect("recorded").locations
            == Some((manifest(), vec![current, previous]))
    );
    let mut wrong = request.scope;
    wrong.authorization =
        ito_ports::acceptance::Authorization::new(wrong.authorization.get() + 1).expect("foreign");
    assert!(matches!(
        store.replacement_files(wrong, &task),
        Err(StoreFailure::Unauthorized)
    ));
    let pending = pins::lease(
        request.scope.profile,
        &group,
        &[fresh(&group[0], 92, "Album/a(1)")],
    );
    let renewed = store.authorize(request.scope.principal)?;
    assert_ne!(request.scope, renewed);
    let change = CommitPlan::replace_missing(&task).expect("unsent");
    assert_eq!(
        store.replace_missing(request.scope, change, &pending),
        Err(StoreFailure::Unauthorized)
    );
    let (_, retained, names) = store
        .replacement_files(renewed, &task)
        .expect("current grant");
    assert!(retained == group && names == reserved);
    store.close()
}

fn fresh(old: &Payload, object: u128, path: &str) -> Payload {
    let mut item = old.clone();
    item.saved = Some(SavedFile {
        parent: old.saved.as_ref().expect("parent").parent,
        identity: FileIdentity::new(object).expect("new object"),
        inode: core::num::NonZeroU128::new(object + 100),
        path: path.into(),
    });
    item
}

#[test]
fn a_forged_or_interrupted_replacement_keeps_every_slot_and_the_previous_revision() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let first = Choice::first(&store, request.clone(), plan);
    let old = vec![payload(1, "Album/a"), payload(3, "Album/c")];
    first.submit(&store, vec![old[1].clone()])?;
    let both = Choice::choose(request.clone(), first.plan.next(), 7, &[file(1), file(3)]);
    both.submit(&store, old.clone())?;
    let task = queue(&store, request.clone(), both.plan.next(), 8);
    let change = CommitPlan::replace_missing(&task).expect("exclusive");
    let new = vec![
        fresh(&old[0], 91, "Album/a(1)"),
        fresh(&old[1], 92, "Album/c"),
    ];
    let submit = |before: &[Payload], after: &[Payload]| {
        store.replace_missing(
            request.scope,
            change.clone(),
            &pins::lease(request.scope.profile, before, after),
        )
    };
    let unchanged = || {
        let listing = both.listing(&store).expect("listing");
        assert_eq!(listing.task, task);
        assert!(listing.locations == Some((manifest(), old.clone())));
    };
    let mut forged = old.clone();
    forged[0].saved.as_mut().expect("candidate").inode = core::num::NonZeroU128::new(555);
    assert_eq!(submit(&forged, &new), Err(StoreFailure::StalePlan));
    unchanged();
    let mut moved = new[1].clone();
    moved.saved.as_mut().expect("location").parent = FileIdentity::new(39).expect("foreign parent");
    for last in [
        moved,
        fresh(&old[1], 92, "Other/c"),
        fresh(&old[1], 92, "Album/subdir/c"),
        fresh(&old[1], old[1].artifact.identity.get(), "Album/reuse"),
        fresh(&old[1], 91, "Album/c"),
        Payload::new(file(3), old[1].artifact.identity),
    ] {
        assert_eq!(
            submit(&old, &[new[0].clone(), last]),
            Err(StoreFailure::InvalidPlan)
        );
        unchanged();
    }
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TRIGGER skip_second BEFORE UPDATE ON saved_files WHEN NEW.file_id=3
             BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(submit(&old, &new), Err(StoreFailure::Corrupt));
    unchanged();
    db.execute_batch("DROP TRIGGER skip_second")?;
    assert_eq!(submit(&old, &new), Ok(()));
    assert_eq!(submit(&old, &new), Err(StoreFailure::StalePlan));
    let expected = change.next().clone();
    assert_eq!(expected.control_version(), task.control_version());
    assert_eq!(expected.revision().get(), task.revision().get() + 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE kind='replace_missing'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM payload_claims", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    assert!(!db.prepare("SELECT 1 FROM attempts")?.exists([])?);
    drop(db);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let listing = both.listing(&store).expect("reopen");
    assert_eq!(listing.task, expected);
    assert!(listing.locations == Some((manifest(), new)));
    store.close()
}

#[test]
fn a_retired_never_sent_choice_can_replace_only_its_own_missing_member() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let bound = displaced::pending(&store, request.clone(), plan)?;
    let binding = bound.writers().bindings().next().expect("bound");
    let key = bound.latest_selection().expect("pending");
    store
        .writer
        .transact(move |db| selection_unpinned(db, binding, key))?;
    let rejected = current(&store, &bound)?;
    assert_eq!(rejected.selection(), None);
    let ready = retire_writer(&store, &rejected)?;
    let queued = queue(&store, request.clone(), &ready, 8);
    let (_, before, _) = store
        .replacement_files(request.scope, &queued)
        .expect("displaced");
    assert!(before == [payload(3, "Album (1)/c")]);
    let after = [fresh(&before[0], 88, "Album (1)/c")];
    let change = CommitPlan::replace_missing(&queued).expect("replace");
    let pins = pins::lease(request.scope.profile, &before, &after);
    assert_eq!(
        store.replace_missing(request.scope, change.clone(), &pins),
        Ok(())
    );
    assert_eq!(current(&store, &queued)?, *change.next());
    assert_eq!(change.next().selection(), None);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (base, selected) = store.displaced_files(store.history(), change.next())?;
    assert!(base == manifest() && selected == after);
    store.close()
}
