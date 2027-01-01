//! Authenticate one bounded batch at a time. Recheck the original grant
//! after a key lookup, including one that returned an error.

use crate::{ProfileError, Scope, Shared, TaskId};
use ito_credentials::TrackerSite;
use ito_ports::{
    network::{TrackerSlot, TrackerSources},
    sources::{MetadataStore, SourceKind, SourceStore, TrackerBatch},
};

#[derive(Default)]
pub(crate) struct Sites {
    pub(super) initial: Option<TrackerBatch>,
    pub(crate) slots: Vec<(TrackerSlot, TrackerSite)>,
}

pub(crate) fn tracker_sites(
    shared: &Shared,
    scope: Scope,
    task: TaskId,
    current: impl Fn() -> Result<(), ProfileError>,
) -> Result<Sites, ProfileError> {
    let verify = |sources: TrackerSources<'_>| -> Result<Vec<TrackerSite>, ProfileError> {
        let result = shared
            .vault()
            .and_then(|vault| vault.tracker_sites(sources));
        current()?;
        Ok(result?)
    };
    let mut sites = Sites::default();
    if let Some(batch) = shared.store.load_sources(scope, task)?
        && batch
            .entries()
            .iter()
            .any(|entry| entry.kind() == SourceKind::Tracker)
    {
        for site in verify(TrackerSources::Initial(&batch))? {
            sites.slots.push((TrackerSlot::Initial(site.ordinal), site));
        }
        sites.initial = Some(TrackerBatch::of(Some(&batch)));
    }
    if let Some(batch) = shared.store.load_metadata_sources(scope, task)?
        && batch
            .sources()
            .entries()
            .iter()
            .any(|entry| entry.kind() == SourceKind::Tracker)
    {
        for site in verify(TrackerSources::Metadata(&batch))? {
            sites
                .slots
                .push((TrackerSlot::Metadata(site.ordinal), site));
        }
    }
    Ok(sites)
}
