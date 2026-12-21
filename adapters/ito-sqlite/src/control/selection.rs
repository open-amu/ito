//! A borrowed lease spans the whole commit. Compare every payload with the
//! same version under the writer lock before reserving the only send right.

use ito_domain::{Binding, Selection, SelectionKey};
use ito_ports::{
    control::{Action, ActionKind, Proposal, SelectionControlStore},
    files::{Manifest, Payload, PayloadLease, PayloadRoot},
    store::{History, StoreFailure},
};

use super::{action, verify_action};
use crate::{SqliteStore, StoreError, selection};

impl SelectionControlStore for SqliteStore {
    fn selection_files(
        &self,
        history: History,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.read(|db| {
            if verify_action(db, history, binding)?.kind() != ActionKind::Select(key) {
                return Err(StoreError::StalePlan);
            }
            selection::files(db, binding, key)
        })
        .map_err(Into::into)
    }

    fn begin_selection<F: PayloadRoot>(
        &self,
        history: History,
        proposal: Proposal,
        lease: &PayloadLease<F>,
    ) -> Result<Action, StoreFailure> {
        let ActionKind::Select(key) = proposal.kind() else {
            return Err(StoreFailure::InvalidPlan);
        };
        let (profile, base, payloads) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let pinned = (base.clone(), payloads.to_vec());
        self.writer
            .submit(false, move |db| {
                let binding = proposal.binding();
                if verify_action(db, history, binding)? != proposal {
                    return Err(StoreError::StalePlan);
                }
                let (_, base, payloads) = selection::files(db, binding, key)?;
                if (base, payloads) != pinned {
                    return Err(StoreError::StalePlan);
                }
                action::reserve(db, history, proposal)
            })
            .map_err(Into::into)
    }
}
