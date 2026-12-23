//! A source attachment is part of managed creation. It must be replayable
//! under the same authority without persisting or exposing the original URLs.

#[path = "sources/admission.rs"]
mod admission;
#[path = "sources/authority.rs"]
mod authority;
#[path = "sources/privacy.rs"]
mod privacy;
#[path = "sources/release.rs"]
mod release;
#[path = "sources/replay.rs"]
mod replay;

use super::*;
use ito_contracts::sources::{Step, Vault};
use ito_domain::{SourceId, TaskId};
use ito_ports::sources::{
    SealedSources, SourceBinding, SourceError, SourceKind, SourceList, SourceStore,
};
use ito_runtime::SourceAdmissionError;

const PRIMARY: &str = "https://origin-marker.example/announce?passkey=first-private-marker";
const FALLBACK: &str = "https://mirror-marker.example/announce?passkey=second-private-marker";

fn trackers(first: &str, second: &str, tier: u16) -> SourceList {
    let mut list = SourceList::new();
    list.push(SourceKind::Tracker, 0, first)
        .expect("first tracker");
    list.push(SourceKind::Tracker, tier, second)
        .expect("second tracker");
    list
}

fn sources() -> SourceList {
    let mut list = trackers(PRIMARY, FALLBACK, 1);
    list.push(
        SourceKind::WebSeed,
        0,
        "http://seed-marker.example/archive/",
    )
    .expect("seed");
    list
}

fn create(host: &Host, client: Client, root: &Root, vault: &Vault) -> Receipt {
    host.files(root)
        .sources(vault)
        .create(client.create(1, 2, 3), &targets(), &sources())
        .expect("accept managed sources")
}

fn load(host: &Host, client: Client, task: TaskId) -> SealedSources {
    let loaded = host
        .store
        .load_sources(client.scope, task)
        .expect("authorized")
        .expect("attached sources");
    assert_eq!(
        loaded.binding(),
        SourceBinding {
            profile: client.scope.profile,
            task,
            source: SourceId::new(2).expect("source")
        }
    );
    loaded
}

fn source_counts(db: &Database) -> (usize, usize) {
    db.reader().query_row(
        "SELECT (SELECT count(*) FROM network_source_sets), (SELECT count(*) FROM network_sources)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).expect("committed attachments")
}

fn storage(reason: StoreFailure) -> SourceAdmissionError {
    SourceAdmissionError::Service(ServiceError::Storage(reason))
}
