//! Priority commands bind the original complete ordered choice, even
//! after a sparse reselection changes the meaning of ordinal positions.

use super::*;
use ito_ports::{
    acceptance::{ConfigureTask, TaskSetting},
    files::FilePreference,
};

#[test]
fn a_late_mismatch_on_a_sparse_choice_never_publishes_a_partial_edit() -> Result<()> {
    let (directory, mode, base, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let request = base.clone();
    let receipt = store
        .writer
        .transact(move |db| Album(8193).insert(db, request, plan))?;
    let current = store
        .task(base.scope, receipt.task)
        .expect("owner")
        .expect("active");
    let all = Album(8193).all();
    let key = all.input.choice().key();
    let selected = all.input.choice().files();
    let first =
        FilePreference::new(selected, &[file(1), file(257), file(8193)]).expect("priorities");
    let command = ConfigureTask {
        request: RequestId::new(5).expect("edit"),
        task: receipt.task,
        expected: current.control_version(),
        setting: TaskSetting::Files {
            execution: current.execution().id,
            selection: key,
            first: first.clone(),
        },
    };
    let edit = Request {
        command: Command::ConfigureTask(command.clone()),
        ..base.clone()
    };
    let plan = CommitPlan::configure_task(&current, command).expect("plan");
    let applied = store
        .commit(edit.clone(), plan.clone())
        .expect("prioritize");
    assert_eq!(store.commit(edit.clone(), plan.clone()), Ok(applied));
    let db = open::reader(&path)?;
    assert_eq!(
        db.query_row(
            "SELECT length(operand) FROM task_edits WHERE kind='files'",
            [],
            |r| r.get::<_, usize>(0)
        )?,
        24 + 1025
    );
    let mut sparse = (1..=8193).step_by(32).map(file).collect::<Vec<_>>();
    assert_eq!(sparse.len(), 257);
    let input = SelectionInput::before_dispatch(&Album(8193), key.manifest_id, &sparse)
        .expect("sparse")
        .replace_before_dispatch(key)
        .expect("replace");
    let select = Select {
        request: RequestId::new(6).expect("choice"),
        task: receipt.task,
        expected: applied.control_version,
    };
    let choice = Choice {
        request: Request {
            command: Command::Select(select),
            ..base.clone()
        },
        plan: CommitPlan::select(plan.next(), select, input.choice()).expect("select"),
        input,
    };
    let SelectionAdmission::Fresh {
        existing,
        names: Some(names),
        ..
    } = store
        .prepare_selection(choice.request.clone(), &choice.input)
        .expect("existing")
    else {
        panic!("fresh")
    };
    assert_eq!(existing.len(), sparse.len());
    assert_eq!(names.reserved.len(), 8193);
    assert!(names.files.is_empty());
    let mut forged = existing.clone();
    forged
        .last_mut()
        .expect("last")
        .saved
        .as_mut()
        .expect("path")
        .inode = core::num::NonZeroU128::new(42);
    assert!(matches!(
        choice.submit(&store, forged),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(
        store.selection_receipt(choice.request.clone(), &sparse),
        Ok(None)
    );
    assert_eq!(
        store.task(base.scope, receipt.task),
        Ok(Some(plan.next().clone()))
    );
    let accepted = choice.submit(&store, existing)?;
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.selection_receipt(choice.request.clone(), &sparse),
        Ok(Some(accepted))
    );
    *sparse.last_mut().expect("last") = file(8192);
    assert_eq!(
        store.selection_receipt(choice.request, &sparse),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(store.commit(edit, plan), Ok(applied));
    let task = store
        .task(base.scope, receipt.task)
        .expect("owner")
        .expect("active");
    assert_eq!(task.latest_selection(), Some(choice.input.choice().key()));
    let settings =
        crate::projection::settings::transfer(&db, receipt.task, task.control_version())?;
    assert_eq!(settings.first, FilePreference::default());
    Ok(())
}
