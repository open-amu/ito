//! The two physical children have fixed relative names. The pipe carries
//! only the identity observed by the dispatching host, never a path to trust.

use ito_fs::Root;
use ito_ports::files::{Artifact, FileIdentity, FileKind, Manifest, Target};
use ito_runtime::{Files, SystemClock};
use ito_sqlite::SqliteStore;

use crate::Host;

/// Independently observe a handoff when two executions could produce
/// identical task views. No driver identity crosses the managed API.
#[cfg(feature = "native")]
pub fn active_execution(path: &std::path::Path, task: ito_domain::TaskId) -> u64 {
    rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("independent observer")
        .query_row(
            "SELECT execution_id FROM executions WHERE task_id=?1 AND active=1",
            [task.get()],
            |row| row.get(0),
        )
        .expect("one active execution")
}

/// Claim a real base group before submitting metadata without a live backend.
/// The caller keeps the physical writer until stop or process termination.
pub fn bind(
    host: &Host,
    client: crate::Client,
    root: &Root,
    receipt: ito_ports::acceptance::Receipt,
) -> (ito_fs::WriteHandle, ito_domain::Binding) {
    use ito_domain::{Attempt, Binding, BindingId, CreateAttempt};
    use ito_ports::{
        delivery::CreateEvidence,
        files::{FileStore, WriteLease},
        store::Claim,
    };
    let ready = host.snapshot(client.scope, receipt.task);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first attempt"),
    };
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("writer"),
    };
    let plan = ito_engine::plan_dispatch(&ready, attempt, Claim::held_by(&ready)).expect("ready");
    let manifest = host
        .store
        .manifest(host.history, receipt.task)
        .expect("held");
    let lease = WriteLease::acquire(root, manifest).expect("pinned");
    host.store
        .dispatch_files(host.history, plan, &lease, None)
        .expect("dispatch");
    let (_, writer) = lease.into_handle();
    host.observe(
        &host.snapshot(client.scope, receipt.task),
        CreateEvidence::Bound(binding),
    );
    (writer, binding)
}

impl Host {
    /// A single root shares the host's existing admission budget.
    pub fn files<'a>(&'a self, root: &'a Root) -> Files<'a, SqliteStore, Root> {
        Files::new(
            self.store.as_ref(),
            self.history,
            root,
            self.session,
            &self.scheduler,
            &SystemClock,
        )
    }
}

/// The fixture writer modifies both the payload and a control file.
pub fn targets() -> [Target; 2] {
    [
        Target {
            path: "data/payload".into(),
            kind: FileKind::Payload,
        },
        Target {
            path: ".resume".into(),
            kind: FileKind::Control,
        },
    ]
}

/// The native writer needs a boundary object before selecting payloads.
pub fn boundary_targets() -> [Target; 2] {
    [
        Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        },
        Target {
            path: "checkpoint".into(),
            kind: FileKind::Control,
        },
    ]
}

/// Transfer the pinned identities only after the attempt is durable.
pub fn encode(manifest: &Manifest) -> String {
    format!(
        "{} {} {} {}",
        manifest.root.get(),
        manifest.container.get(),
        manifest.artifacts[0].identity.get(),
        manifest.artifacts[1].identity.get()
    )
}

/// Reconstruct the trusted test protocol's exact object identities.
pub fn decode(line: &str) -> Manifest {
    let mut parts = line.split_ascii_whitespace();
    let mut object = || {
        FileIdentity::new(parts.next().expect("token").parse().expect("number")).expect("nonzero")
    };
    let manifest = Manifest {
        root: object(),
        container: object(),
        artifacts: targets()
            .into_iter()
            .map(|target| Artifact {
                key: target.path.clone(),
                target,
                identity: object(),
            })
            .collect(),
    };
    assert!(parts.next().is_none());
    manifest.check().expect("complete handoff");
    manifest
}
