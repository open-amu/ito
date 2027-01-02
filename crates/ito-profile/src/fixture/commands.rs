//! Exercise the independent host when a test needs a task predating
//! the managed initial choice. Observe exact receipts under a fresh grant.

use crate::{HostTaskId, ProfileClient, Receipt};
use ito_domain::{Download, OutputId, SourceId};
use ito_ports::{
    acceptance::{AcceptanceStore, Command, Create, Request, WindowId},
    files::{FileKind, Target},
};
use std::{
    num::{NonZeroU32, NonZeroU64},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

pub(crate) fn host_id() -> HostTaskId {
    static ID: AtomicU64 = AtomicU64::new(1);
    HostTaskId::from_bytes(u128::from(ID.fetch_add(1, Ordering::Relaxed)).to_be_bytes())
}

pub(crate) fn window(app: &ProfileClient) -> WindowId {
    app.shared
        .store
        .issue_window(app.scope, NonZeroU32::new(3600).expect("hour"))
        .expect("window")
}

// Only the host issues windows in these fixtures. Keep an independently
// known key to prove a submission did or did not produce a receipt.
pub(crate) fn next_window(app: &ProfileClient) -> WindowId {
    let mut next = window(app);
    next.serial = NonZeroU64::new(next.serial.get() + 1).expect("next");
    next
}

pub(crate) fn receipt(app: &ProfileClient, window: WindowId) -> Option<Receipt> {
    app.shared
        .store
        .receipt(app.scope, window.request_id().expect("id"))
        .expect("lookup")
}

pub(crate) fn unselected(app: &ProfileClient, bytes: &[u8]) -> Receipt {
    let window = window(app);
    let request = window.request_id().expect("id");
    let (info, sources) = crate::Metainfo::extract(bytes).expect("metainfo");
    assert!(sources.entries().is_empty());
    let bytes = info
        .metainfo_bytes()
        .clone()
        .with_names(Arc::new(info.names().expect("names")));
    let header = Request {
        scope: app.scope,
        window,
        command: Command::Create(Create {
            request,
            download: Download {
                source: SourceId::new(request.get()).expect("source"),
                output: OutputId::new(request.get()).expect("output"),
            },
        }),
    };
    let roots = app.shared.roots().expect("registrations");
    let files = app.shared.files(&roots.select(None).expect("default").root);
    files
        .create_with_metainfo(
            header,
            &[
                Target {
                    path: "edge".into(),
                    kind: FileKind::Boundary,
                },
                Target {
                    path: "checkpoint".into(),
                    kind: FileKind::Control,
                },
            ],
            &bytes,
        )
        .expect("unselected task")
}

// The independent host can request a new readback of unchanged files
// on a specific live binding. The managed host coalesces equal choices.
pub(crate) fn reselect_writer(
    app: &ProfileClient,
    task: &ito_domain::Task,
    files: &[crate::FileId],
) -> Result<Receipt, crate::ProfileError> {
    let window = window(app);
    let command = Command::Select(ito_ports::acceptance::Select {
        task: task.execution().task,
        request: window.request_id()?,
        expected: task.control_version(),
    });
    let request = Request {
        command,
        window,
        scope: app.scope,
    };
    app.shared.call(|| {
        let task_id = task.execution().task;
        let _edit = app.shared.exclusive(task_id)?;
        let current = app.task(task_id)?;
        assert_eq!(current.execution(), task.execution());
        assert_eq!(current.control_version(), task.control_version());
        assert_eq!(current.confirmed_selection(), task.confirmed_selection());
        let input = app.selection_input(&current, files)?;
        let root = app.shared.output(task_id)?.root;
        match app.shared.files(&root).select(request.clone(), input) {
            Err(ito_runtime::ServiceError::Storage(ito_ports::store::StoreFailure::StalePlan))
                if app.task(task_id)?.revision() != current.revision() =>
            {
                Err(ito_ports::store::StoreFailure::Busy.into())
            }
            other => Ok(other?),
        }
    })
}

pub(crate) fn selection_receipt(
    app: &ProfileClient,
    window: WindowId,
    task: crate::TaskId,
    expected: crate::ControlVersion,
    files: &[crate::FileId],
) -> Result<crate::ControlVersion, crate::ProfileError> {
    let command = Command::Select(ito_ports::acceptance::Select {
        request: window.request_id()?,
        task,
        expected,
    });
    let request = Request {
        scope: app.scope,
        window,
        command,
    };
    Ok(app
        .shared
        .store
        .selection_receipt(request, files)?
        .expect("original choice")
        .control_version)
}
