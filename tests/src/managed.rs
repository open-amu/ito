//! The two physical children have fixed relative names. The pipe carries
//! only the identity observed by the dispatching host, never a path to trust.

use ito_fs::Root;
use ito_ports::files::{Artifact, FileIdentity, FileKind, Manifest, Target};
use ito_runtime::{Files, SystemClock};
use ito_sqlite::SqliteStore;

use crate::Host;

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

/// Transfer the pinned identities only after the attempt is durable.
pub fn encode(manifest: &Manifest) -> String {
    format!(
        "{} {} {} {} {} {}",
        manifest.name,
        manifest.root.device,
        manifest.root.inode,
        manifest.container.inode,
        manifest.artifacts[0].identity.inode,
        manifest.artifacts[1].identity.inode
    )
}

/// Reconstruct the trusted test protocol's exact object identities.
pub fn decode(line: &str) -> Manifest {
    let mut parts = line.split_ascii_whitespace();
    let name = parts.next().expect("container").to_owned();
    let device = parts
        .next()
        .expect("volume")
        .parse()
        .expect("volume number");
    let mut object = || FileIdentity {
        device,
        inode: parts
            .next()
            .expect("object")
            .parse()
            .expect("object number"),
    };
    let manifest = Manifest {
        root: object(),
        container: object(),
        name,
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
