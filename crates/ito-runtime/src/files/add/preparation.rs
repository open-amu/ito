//! Keep identities through a short refusal, never open handles. A new
//! attempt must acquire the guard and pin exactly the original files.

use super::{AddInput, SourceAdmissionError};
use crate::{
    files::{group_bytes, selection::initial_bytes, sources::batch_bytes},
    scheduler::{Permit, Scheduler},
};
use ito_ports::{
    acceptance::Receipt,
    files::{FileKind, Target},
    sources::{SourceError, SourceVault},
};
use ito_ports::{
    files::{InitialSelection, Manifest, Payload, PayloadLease, PayloadNames, PayloadRoot},
    store::StoreFailure,
};

pub(super) struct Preparation {
    pub(super) base: Manifest,
    pub(super) permit: Permit,
    payloads: Option<Vec<Payload>>,
}

impl Preparation {
    pub(super) fn new(base: Manifest, permit: Permit) -> Self {
        Self {
            base,
            permit,
            payloads: None,
        }
    }

    pub(super) fn pin<F: PayloadRoot>(
        &mut self,
        root: &F,
        initial: &InitialSelection,
    ) -> Result<PayloadLease<F>, StoreFailure> {
        let payloads = match &self.payloads {
            Some(candidate) => candidate,
            None => {
                let members = initial.input.choice().files();
                let names = Self::names(initial)?;
                let prepared = root.prepare_payloads(&self.base, members, Some(&names))?;
                if prepared
                    .iter()
                    .map(|file| file.file_id)
                    .ne(members.iter().copied())
                {
                    return Err(StoreFailure::InvalidPlan);
                }
                self.payloads.insert(prepared)
            }
        };
        PayloadLease::acquire(root, self.base.clone(), payloads.clone())
    }

    fn names(initial: &InitialSelection) -> Result<PayloadNames, StoreFailure> {
        let names = initial.metainfo.names().ok_or(StoreFailure::InvalidPlan)?;
        let members = initial.input.choice().files();
        let mut files = Vec::with_capacity(members.len());
        for member in members {
            let index = names
                .files()
                .binary_search_by_key(&member.get(), |file| file.file_id.get())
                .map_err(|_| StoreFailure::InvalidPlan)?;
            let mut file = names.files()[index].clone();
            if names.multi_file() {
                file.path = format!("{}/{}", names.title(), file.path);
            }
            files.push(file);
        }
        Ok(PayloadNames {
            files,
            folder: None,
            reserved: Vec::new(),
        })
    }
}

pub(super) fn targets() -> [Target; 2] {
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

impl AddInput<'_> {
    pub(super) fn reserve<'a>(
        &self,
        scheduler: &Scheduler,
        targets: &[Target],
        vault: Option<&'a dyn SourceVault>,
    ) -> Result<(Option<&'a dyn SourceVault>, Option<Permit>), SourceAdmissionError> {
        let (vault, extra) = if self.sources.entries().is_empty() {
            (None, 0)
        } else {
            (
                Some(vault.ok_or(SourceError::KeyUnavailable)?),
                batch_bytes(self.sources)?,
            )
        };
        let choice = self.initial.input.choice();
        let selection = initial_bytes(choice.files().len(), choice.manifest().slot_count())?;
        let bytes = group_bytes(targets.len())?
            .checked_mul(2)
            .and_then(|n| n.checked_add(extra))
            .and_then(|n| n.checked_add(size_of::<(AddInput<'_>, Receipt)>()))
            .and_then(|n| n.checked_add(selection))
            .ok_or(StoreFailure::OutOfRange)?;
        let permit = match &self.prepared {
            Some(stage) if stage.permit.belongs_to(scheduler) => None,
            Some(_) => return Err(StoreFailure::Unauthorized.into()),
            None => Some(scheduler.ordinary(bytes)?),
        };
        Ok((vault, permit))
    }
}
