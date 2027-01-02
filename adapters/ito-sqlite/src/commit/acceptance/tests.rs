//! A selection header cannot stand in for the attached file set, even
//! when the caller supplies an otherwise valid plan or receipt key.

use std::num::NonZeroU32;

use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Download, FileId, FileManifest, InstanceEpoch,
    InstanceId, LayoutEntry, ManifestId, OutputId, RequestId, Selection, Session, SourceId,
};
use ito_ports::{
    acceptance::{AcceptanceStore, Assignment, Create, PrincipalId, Select},
    files::{Artifact, FileKind, FileStore},
    store::{ProfileId, StoreEpoch, StoreFailure},
};

use super::*;
use crate::{OpenMode, SqliteStore, commit};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        100
    }
}

pub(crate) fn bound_task(store: &SqliteStore) -> (Request, Binding, CommitPlan) {
    let scope = store
        .authorize(PrincipalId::new(1).expect("owner"))
        .expect("grant");
    let window = store.issue_window(scope, NonZeroU32::MIN).expect("window");
    let create = Create {
        request: RequestId::new(1).expect("create"),
        download: Download {
            source: SourceId::new(2).expect("source"),
            output: OutputId::new(3).expect("output"),
        },
    };
    let request = Request {
        scope,
        window,
        command: Command::Create(create),
    };
    let root = FileIdentity::new(4).expect("root");
    let target = Target {
        path: "boundary".into(),
        kind: FileKind::Boundary,
    };
    let Admission::Create {
        task, execution, ..
    } = store
        .prepare_files(request.clone(), root, vec![target.clone()], None)
        .expect("prepare")
    else {
        panic!("expected fresh assignment")
    };
    let base = Manifest {
        root,
        container: FileIdentity::new(5).expect("container"),
        artifacts: vec![Artifact {
            target,
            key: "boundary".into(),
            identity: FileIdentity::new(6).expect("object"),
        }],
    };
    let assignment = Assignment {
        task,
        execution,
        session: Session {
            instance: InstanceId::new(7).expect("instance"),
            epoch: InstanceEpoch::new(8).expect("session"),
        },
    };
    let initial = CommitPlan::create(create, assignment);
    let attempt = CreateAttempt {
        execution: initial.next().execution(),
        number: Attempt::new(1).expect("attempt"),
    };
    store
        .commit_files(request.clone(), initial.clone(), base.clone(), None)
        .expect("accept");
    let sent = CommitPlan::dispatch(initial.next(), attempt).expect("plan dispatch");
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("binding"),
    };
    let bound = CommitPlan::bind(sent.next(), binding).expect("plan binding");
    store
        .writer
        .transact(move |db| commit::dispatch_files(db, &sent, &base, None))
        .expect("dispatch");
    store
        .commit_transition(scope.history(), bound.clone())
        .expect("binding");
    let command = Command::Select(Select {
        request: RequestId::new(10).expect("select"),
        task,
        expected: bound.next().control_version(),
    });
    (Request { command, ..request }, binding, bound)
}

fn choice(binding: Binding, file_id: FileId) -> SelectionInput {
    let manifest_id = ManifestId::new(11).expect("manifest");
    let layout = [1, 2].map(|raw| LayoutEntry::Payload {
        file_id: FileId::new(raw).expect("file"),
        bytes: 10,
    });
    let manifest = FileManifest::new(manifest_id, 8, &layout).expect("layout");
    let selection = Selection::new(&manifest, manifest_id, &[file_id]).expect("file set");
    SelectionInput::new(binding, selection).expect("complete input")
}

fn profile() -> Result<(crate::fixture::TempDir, SqliteStore)> {
    let directory = crate::fixture::tempdir()?;
    let mode = OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("history"),
    };
    let store = SqliteStore::open(&directory.path().join("state.db"), mode, FixedClock)?;
    Ok((directory, store))
}

fn submit(
    store: &SqliteStore,
    request: Request,
    plan: &CommitPlan,
    input: &SelectionInput,
) -> Result<Receipt> {
    let input = input.clone();
    let plan = plan.clone();
    store.writer.transact(move |db| {
        let payload = Payload::new(
            input.choice().files()[0],
            FileIdentity::new(12).expect("object"),
        );
        accept_selection(db, &FixedClock, request, &plan, &input, &[payload])
    })
}

#[test]
fn bare_replay_and_a_different_choice_at_the_same_version_cannot_bypass_acceptance() -> Result<()> {
    let (_directory, store) = profile()?;
    let (request, binding, bound) = bound_task(&store);
    let Command::Select(command) = request.command else {
        panic!("select")
    };
    let first = FileId::new(1).expect("first");
    let input = choice(binding, first);
    let changed = choice(binding, FileId::new(2).expect("second"));
    let plan = CommitPlan::select(bound.next(), command, input.choice()).expect("plan");
    let bare = || {
        let request = request.clone();
        assert_eq!(
            store.prepare(request.clone()),
            Err(StoreFailure::InvalidPlan)
        );
        assert_eq!(
            store.commit(request.clone(), plan.clone()),
            Err(StoreFailure::InvalidPlan)
        );
        let bare_plan = plan.clone();
        assert!(matches!(
            store
                .writer
                .transact(move |db| commit::accept(db, &FixedClock, request, &bare_plan)),
            Err(StoreError::InvalidPlan)
        ));
    };
    let submit = |attached| submit(&store, request.clone(), &plan, attached);
    bare();
    assert!(matches!(submit(&changed), Err(StoreError::InvalidPlan)));
    assert_eq!(store.receipt(request.scope, command.request), Ok(None));
    assert_eq!(
        store.task(request.scope, command.task),
        Ok(Some(bound.next().clone()))
    );
    let receipt = submit(&input)?;
    assert_eq!(receipt.sequence.get(), 4);
    bare();
    assert_eq!(submit(&input)?, receipt);
    assert!(matches!(submit(&changed), Err(StoreError::RequestConflict)));
    let prepare =
        |candidate| store.read(|db| prepare_selection(db, &FixedClock, request.clone(), candidate));
    assert_eq!(prepare(&input)?, Admission::Replay(receipt));
    assert!(matches!(
        prepare(&changed),
        Err(StoreError::RequestConflict)
    ));
    assert_eq!(
        store.receipt(request.scope, command.request),
        Ok(Some(receipt))
    );
    assert_eq!(
        store.task(request.scope, command.task),
        Ok(Some(plan.next().clone()))
    );
    Ok(())
}

#[test]
fn a_suppressed_selection_event_rolls_back_the_entire_group_and_receipt() -> Result<()> {
    let (_directory, store) = profile()?;
    let (request, binding, bound) = bound_task(&store);
    let Command::Select(command) = request.command else {
        panic!("select")
    };
    let input = choice(binding, FileId::new(1).expect("first"));
    let plan = CommitPlan::select(bound.next(), command, input.choice()).expect("plan");
    store.writer.transact(|db| {
        db.execute_batch(
            "CREATE TEMP TRIGGER skip_choice BEFORE INSERT ON events
             WHEN NEW.kind='select' BEGIN SELECT RAISE(IGNORE); END;",
        )?;
        Ok(())
    })?;
    assert!(matches!(
        submit(&store, request.clone(), &plan, &input),
        Err(StoreError::Corrupt)
    ));
    assert_eq!(store.receipt(request.scope, command.request), Ok(None));
    assert_eq!(
        store.task(request.scope, command.task),
        Ok(Some(bound.next().clone()))
    );
    store.read(|db| {
        for table in [
            "content_layouts",
            "selections",
            "selection_members",
            "selection_heads",
            "selection_rejections",
            "payloads",
            "payload_claims",
        ] {
            assert!(
                !db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?,
                "{table}"
            );
        }
        assert!(
            !db.prepare("SELECT 1 FROM operations WHERE kind='select'")?
                .exists([])?
        );
        assert!(
            db.prepare("SELECT 1 FROM event_cursor WHERE high_water=3")?
                .exists([])?
        );
        assert!(db.prepare("SELECT 1 FROM file_claims")?.exists([])?);
        Ok(())
    })?;
    store
        .writer
        .transact(|db| Ok(db.execute_batch("DROP TRIGGER skip_choice")?))?;
    let receipt = submit(&store, request.clone(), &plan, &input)?;
    assert_eq!(receipt.sequence.get(), 4);
    assert_eq!(
        store.task(request.scope, command.task),
        Ok(Some(plan.next().clone()))
    );
    Ok(())
}
