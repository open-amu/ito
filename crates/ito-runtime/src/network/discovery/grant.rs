//! Reacquire short driver turns for sampling and ingestion. No binding
//! exclusion, database transaction or driver permit spans an announcement.

use super::{Network, NetworkSnapshot, TrackerTarget};
use crate::{TrackerSlot, WorkerError, scheduler::Permit};
use ito_domain::{SelectionKey, SourceId};
use ito_engine::network::tracker_selection;
use ito_ports::{
    network::{
        NetworkAction, NetworkConnections, NetworkDriver, NetworkSessionStore, TrackerDriver,
        TrackerError, TrackerSources,
    },
    session::DriverResolver,
    sources::{MetadataStore, SealedMetadata, SealedSources, SourceBinding, SourceKind},
    store::StoreFailure,
};

pub(super) enum Batch {
    Initial(SealedSources),
    Metadata(SealedMetadata),
}

impl Batch {
    pub(super) fn sources(&self) -> TrackerSources<'_> {
        match self {
            Self::Initial(batch) => TrackerSources::Initial(batch),
            Self::Metadata(batch) => TrackerSources::Metadata(batch),
        }
    }
}

pub(super) struct Grant<'a> {
    expected: &'a NetworkSnapshot,
    target: TrackerTarget,
    source: SourceId,
    pub(super) action: NetworkAction,
    pub(super) selection: SelectionKey,
}

impl<'a> Grant<'a> {
    pub(super) fn capture<S: NetworkSessionStore + MetadataStore, R: ?Sized>(
        worker: &Network<'_, S, R>,
        expected: &'a NetworkSnapshot,
        target: TrackerTarget,
    ) -> Result<Self, WorkerError> {
        if target.scope.history() != expected.history() {
            return Err(StoreFailure::WrongEpoch.into());
        }
        let task = worker
            .store
            .task(target.scope, target.binding.attempt.execution.task)?
            .ok_or(TrackerError::Forbidden)?;
        let state = worker.session(expected, target.binding)?;
        let action = &state
            .status
            .latest
            .as_ref()
            .ok_or(TrackerError::Forbidden)?
            .action;
        if action.binding != target.binding
            || action.history != expected.history()
            || task.execution() != target.binding.attempt.execution
        {
            return Err(TrackerError::Forbidden.into());
        }
        let selection =
            tracker_selection(&state, action, target.protocol).ok_or(TrackerError::Forbidden)?;
        Ok(Self {
            expected,
            target,
            source: task.download().source,
            action: action.clone(),
            selection,
        })
    }

    pub(super) fn load<S: MetadataStore>(&self, store: &S) -> Result<(Batch, u16), WorkerError> {
        let scope = self.target.scope;
        let task = self.action.binding.attempt.execution.task;
        let owner = SourceBinding {
            profile: scope.profile,
            task,
            source: self.source,
        };
        let missing = TrackerError::Forbidden;
        let (batch, ordinal) = match self.target.slot {
            TrackerSlot::Initial(n) => {
                let batch = store
                    .load_sources(scope, task)?
                    .filter(|b| b.binding() == owner)
                    .ok_or(missing)?;
                (Batch::Initial(batch), n.get())
            }
            TrackerSlot::Metadata(n) => {
                let batch = store
                    .load_metadata_sources(scope, task)?
                    .filter(|b| {
                        b.sources().binding() == owner
                            && b.manifest_id() == self.selection.manifest_id
                    })
                    .ok_or(missing)?;
                (Batch::Metadata(batch), n.get())
            }
        };
        let list = match batch.sources() {
            TrackerSources::Initial(source) => source,
            TrackerSources::Metadata(meta) => meta.sources(),
        };
        if list
            .context(ordinal)
            .is_none_or(|slot| slot.kind != SourceKind::Tracker)
        {
            return Err(TrackerError::Invalid.into());
        }
        Ok((batch, ordinal))
    }

    pub(super) fn current<
        S: NetworkSessionStore + MetadataStore,
        R: DriverResolver<Driver: TrackerDriver> + ?Sized,
    >(
        &self,
        worker: &Network<'_, S, R>,
        driver: &R::Driver,
    ) -> Result<(), WorkerError> {
        let binding = self.target.binding;
        let current = worker.session(self.expected, binding)?;
        if tracker_selection(&current, &self.action, self.target.protocol) != Some(self.selection)
            || worker
                .store
                .task(self.target.scope, binding.attempt.execution.task)?
                .is_none()
            || !driver.accepts_network_source(self.action.context.privacy)
            || driver.network_hold(binding).is_some()
        {
            return Err(TrackerError::Cancelled.into());
        }
        Ok(())
    }

    pub(super) fn with_driver<
        T,
        S: NetworkSessionStore + MetadataStore,
        R: DriverResolver<Driver: TrackerDriver> + ?Sized,
    >(
        &self,
        worker: &Network<'_, S, R>,
        driver: &R::Driver,
        permit: &mut Permit,
        operation: impl FnOnce(NetworkConnections) -> Result<T, TrackerError>,
    ) -> Result<T, WorkerError> {
        let binding = self.target.binding;
        let mut turn = permit.binding_turn(binding)?;
        let _call = turn
            .permit()
            .driver_turn(binding.attempt.execution.session.instance)?;
        self.current(worker, driver)?;
        let connections = worker.verify_route(self.expected, driver, &self.action)?;
        self.current(worker, driver)?;
        let result = operation(connections)?;
        self.current(worker, driver)
            .inspect_err(|_| driver.inhibit_network(binding))?;
        Ok(result)
    }
}
