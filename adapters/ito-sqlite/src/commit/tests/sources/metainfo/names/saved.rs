//! A saved location belongs to the admitted task across reselection.
//! Only its immutable identity may survive release for receipt replay.

use super::*;
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, FileId, FileManifest, Generation, LayoutEntry,
    ManifestId, RetirementCompletion,
};
use ito_ports::{
    acceptance::{Pause, Select},
    checkpoint::CheckpointStore,
    files::{Payload, SavedFile, SelectionAdmission, SelectionInput, SelectionStore},
    sources::{MetainfoLayout, SourceError},
};

mod add;
mod atomic;
mod damage;
mod displaced;
mod materialize;
mod recheck;
mod replacement;

fn attempt(task: &Task) -> CreateAttempt {
    CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(1).expect("first"),
    }
}

fn issue(store: &SqliteStore, plan: CommitPlan) -> Result<()> {
    store
        .writer
        .transact(move |db| dispatch_files(db, &plan, &manifest(), Some(ORIGINAL)))
}

fn bind(store: &SqliteStore, dispatched: &Task) -> Result<Task> {
    let binding = Binding {
        id: BindingId::new(dispatched.execution().id.get()).expect("binding"),
        attempt: attempt(dispatched),
    };
    let bound = CommitPlan::bind(dispatched, binding).expect("bind");
    store.commit_transition(store.history(), bound.clone())?;
    let task = bound.next().clone();
    store
        .writer
        .transact(move |db| control_reply(db, &task, binding, true))?;
    current(store, bound.next())
}

fn current(store: &SqliteStore, prior: &Task) -> Result<Task> {
    let task = prior.execution().task;
    store.read(|db| crate::projection::task(db, task)?.ok_or(StoreError::Corrupt))
}

fn retire_writer(store: &SqliteStore, bound: &Task) -> Result<Task> {
    let mut next = bound.execution();
    next.id = store.next_execution(store.history()).expect("next");
    next.generation = Generation::new(next.generation.get() + 1).expect("generation");
    next.session.epoch = InstanceEpoch::new(next.session.epoch.get() + 1).expect("session");
    let retirement =
        CommitPlan::retire(bound, next, RetirementCompletion::Discard).expect("retire");
    store.writer.transact(move |db| retire(db, &retirement))?;
    current(store, bound)
}

struct Layout(u64);

fn file(n: u64) -> FileId {
    FileId::new(n).expect("file")
}

impl MetainfoLayout for Layout {
    fn for_manifest(
        &self,
        id: ManifestId,
    ) -> std::result::Result<(MetainfoBytes, FileManifest), SourceError> {
        let layout = FileManifest::new(
            id,
            4,
            &[
                LayoutEntry::Payload {
                    file_id: file(1),
                    bytes: self.0,
                },
                LayoutEntry::Padding { bytes: 3 },
                LayoutEntry::Payload {
                    file_id: file(3),
                    bytes: 3,
                },
            ],
        )
        .expect("native slots");
        Ok((named("Album"), layout))
    }
}

fn payload(id: u64, path: &str) -> Payload {
    let mut item = Payload::new(
        file(id),
        FileIdentity::new(u128::from(id) + 20).expect("token"),
    );
    item.saved = Some(SavedFile {
        parent: FileIdentity::new(19).expect("album"),
        identity: item.artifact.identity,
        path: path.into(),
        inode: core::num::NonZeroU128::new(u128::MAX - u128::from(id)),
    });
    item
}

#[derive(Clone)]
struct Choice {
    request: Request,
    input: SelectionInput,
    plan: CommitPlan,
}

impl Choice {
    fn first(store: &SqliteStore, request: Request, create: CommitPlan) -> Self {
        let receipt = store
            .commit_files(
                request.clone(),
                create.clone(),
                manifest(),
                Some(named("Album")),
            )
            .expect("admit");
        let pause = Pause {
            request: RequestId::new(5).expect("pause"),
            task: receipt.task,
            expected: receipt.control_version,
        };
        let paused = CommitPlan::pause(create.next(), pause).expect("pause");
        store
            .commit(
                Request {
                    command: Command::Pause(pause),
                    ..request
                },
                paused.clone(),
            )
            .expect("pause before dispatch");
        Self::choose(request, paused.next(), 6, &[file(3)])
    }

    fn choose(request: Request, task: &Task, id: u64, files: &[FileId]) -> Self {
        let command = Select {
            request: RequestId::new(id).expect("selection"),
            task: task.execution().task,
            expected: task.control_version(),
        };
        let mut input = SelectionInput::before_dispatch(
            &Layout(1),
            ManifestId::new(18).expect("layout"),
            files,
        )
        .expect("verified input");
        if let Some(latest) = task.latest_selection() {
            input = input.replace_before_dispatch(latest).expect("replace");
        }
        Self {
            request: Request {
                command: Command::Select(command),
                ..request
            },
            plan: CommitPlan::select(task, command, input.choice()).expect("select"),
            input,
        }
    }

    fn submit(&self, store: &SqliteStore, items: Vec<Payload>) -> Result<Receipt> {
        let Self {
            request,
            plan,
            input,
        } = self.clone();
        store
            .writer
            .transact(move |db| accept_selection(db, &FixedClock, request, &plan, &input, &items))
    }

    fn listing(
        &self,
        store: &SqliteStore,
    ) -> std::result::Result<ito_ports::sources::FileListing, StoreFailure> {
        Ok(store
            .file_listing(self.request.scope, self.plan.next().execution().task)?
            .expect("owner"))
    }

    fn check(
        &self,
        store: &SqliteStore,
        existing: &[Payload],
        folder: Option<&str>,
        path: &str,
        id: u64,
    ) {
        let SelectionAdmission::Fresh {
            existing: held,
            names: Some(names),
            ..
        } = store
            .prepare_selection(self.request.clone(), &self.input)
            .expect("authorized intent")
        else {
            panic!("missing saved names")
        };
        assert!(held == existing);
        assert_eq!(names.folder.as_deref(), folder);
        assert!(
            names.files
                == [FileName {
                    file_id: file(id),
                    bytes: id,
                    path: path.into()
                }]
        );
    }
}

#[test]
fn an_allocated_folder_and_deselected_objects_survive_until_release() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let first = Choice::first(&store, request.clone(), plan);
    assert!(first.listing(&store).expect("list").locations.is_none());
    first.check(&store, &[], None, "Album/c", 3);
    let c = payload(3, "Album (1)/c");
    let receipt = first.submit(&store, vec![c.clone()])?;
    assert_eq!(first.submit(&store, vec![payload(3, "Album/c")])?, receipt);
    let a = payload(1, "Album (1)/a");
    let both = Choice::choose(request.clone(), first.plan.next(), 7, &[file(3), file(1)]);
    both.check(
        &store,
        std::slice::from_ref(&c),
        Some("Album (1)"),
        "Album/a",
        1,
    );
    assert!(matches!(
        both.submit(&store, vec![a.clone(), payload(3, "Album (1)/other")]),
        Err(StoreError::InvalidPlan)
    ));
    let next = Choice::choose(request.clone(), first.plan.next(), 7, &[file(1)]);
    next.check(&store, &[], Some("Album (1)"), "Album/a", 1);
    assert!(matches!(
        next.submit(&store, vec![payload(1, "Album/a")]),
        Err(StoreError::InvalidPlan)
    ));
    next.submit(&store, vec![a.clone()])?;
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let listing = next.listing(&store).expect("reopen");
    assert_eq!(listing.selected.len(), 1);
    assert_eq!(listing.selected[0].file_id, file(1));
    assert!(listing.locations == Some((manifest(), vec![a, c])));
    let command = Remove {
        request: RequestId::new(8).expect("remove"),
        task: receipt.task,
        expected: next.plan.next().control_version(),
    };
    let remove = CommitPlan::remove(next.plan.next(), command).expect("remove");
    let release = CommitPlan::release(remove.next()).expect("release");
    store
        .commit(
            Request {
                command: Command::Remove(command),
                ..request
            },
            remove,
        )
        .expect("remove");
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TRIGGER suppress_release BEFORE DELETE ON saved_files
             WHEN OLD.file_id=3 BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    let tentative = release.clone();
    assert!(matches!(
        store
            .writer
            .transact(move |db| release_with_files(db, &tentative, Some(&manifest()))),
        Err(StoreError::Corrupt)
    ));
    assert_eq!(
        first.listing(&store).expect("still held").task,
        *release.expected().expect("before release")
    );
    for table in ["task_file_names", "saved_files", "payload_claims"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, usize>(0))?,
            2
        );
    }
    db.execute_batch("DROP TRIGGER suppress_release")?;
    assert!(store.writer.transact(move |db| release_with_files(
        db,
        &release,
        Some(&manifest())
    ))?);
    for table in ["task_file_names", "saved_files", "payload_claims"] {
        assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
    }
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let released = first.listing(&store).expect("released");
    assert!(released.files.is_empty() && released.locations.is_none());
    assert_eq!(
        store.task_details(
            request.scope,
            &[(receipt.task, receipt.control_version, receipt.revision)]
        )?[0]
            .title
            .as_deref(),
        Some("Album")
    );
    assert!(
        matches!(store.prepare_selection(first.request, &first.input), Ok(SelectionAdmission::Replay(r)) if r == receipt)
    );
    store.close()
}
