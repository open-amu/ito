//! Extend a verified group under its original drain lock. Check the
//! existing base pins before minting any new payload file.

use super::{Access, Container, Member};
use crate::{
    Result,
    os::{check_identity, create_artifact, identity, sync_directory, sync_file},
    root::Anchor,
    stamp::{self, Stamp},
};
use ito_ports::files::{FileId, Manifest, Payload, PayloadNames};
use std::sync::Arc;

impl Container {
    pub(crate) fn check_payloads(
        _anchor: &Anchor,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<()> {
        Payload::check_group(base, payloads)?;
        #[cfg(windows)]
        for payload in payloads {
            if let Some(saved) = &payload.saved {
                if saved.path.encode_utf16().count() > _anchor.payload_units() {
                    return Err(ito_ports::store::StoreFailure::OutOfRange);
                }
            } else {
                _anchor.check_target(&payload.artifact.target)?;
            }
        }
        Ok(())
    }

    /// Extensions share the original drain lock. They never take the exclusive
    /// writer lock away from the writer that already owns the base.
    pub(crate) fn extension(
        anchor: Arc<Anchor>,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Self> {
        Self::check_payloads(&anchor, base, payloads)?;
        Self::checked_base(anchor, base)
    }

    fn checked_base(anchor: Arc<Anchor>, base: &Manifest) -> Result<Self> {
        let container = Self::open(anchor, base, None)?;
        container.check_base(base)?;
        Ok(container)
    }

    pub(crate) fn check_base(&self, base: &Manifest) -> Result<()> {
        for (index, artifact) in base.artifacts.iter().enumerate() {
            self.lookup(Member::Base(index), artifact, Access::Read)?;
        }
        self.check()
    }

    pub(crate) fn prepare_payloads(
        anchor: Arc<Anchor>,
        base: &Manifest,
        missing: &[FileId],
        names: Option<&PayloadNames>,
    ) -> Result<Vec<Payload>> {
        Payload::check_missing(base, missing)?;
        let mut payloads = missing
            .iter()
            .map(|&file_id| stamp::issue().map(|token| Payload::new(file_id, token)))
            .collect::<Result<Vec<_>>>()?;
        let container = if let Some(names) = names {
            // The token is only a claim here. Allocation fits and checks
            // the real output path under its own parent, outside the base.
            Payload::check_group(base, &payloads)?;
            let container = Self::checked_base(anchor, base)?;
            container.allocate(names, &mut payloads)?;
            container
        } else {
            let container = Self::extension(anchor, base, &payloads)?;
            for payload in &payloads {
                container.create_payload(payload)?;
            }
            container
        };
        container.check()?;
        Ok(payloads)
    }

    // The name has been checked against the object's random token. Exclusive
    // creation prevents a prior failed reservation from granting write access.
    fn create_payload(&self, payload: &Payload) -> Result<()> {
        let artifact = &payload.artifact;
        let file = create_artifact(&self.directory, &artifact.target.path, artifact.target.kind)?;
        Stamp::payload(&self.name, payload.file_id, artifact).install(&file)?;
        sync_file(&file)?;
        sync_directory(&self.directory)?;
        let current = self.lookup(Member::Payload(payload.file_id), artifact, Access::Read)?;
        check_identity(&current, identity(&file)?)
    }
}

// The group owns its container until every payload pin has dropped.
// A partial open drops the same number it charged before the first pin.
impl Container {
    pub(crate) fn pin_payloads(
        &mut self,
        payloads: &[Payload],
        access: Access,
    ) -> Result<Vec<crate::pin::Pin<FileId>>> {
        let anchor = self.guard.anchor();
        anchor.acquire_pins(payloads.len());
        self.selected += payloads.len();
        let mut files = Vec::with_capacity(payloads.len());
        for payload in payloads {
            let file = crate::pin::Pin::payload(self, payload, access).inspect_err(|cause| {
                if *cause == ito_ports::store::StoreFailure::Busy {
                    // Charge the complete demand before the partial group
                    // unwinds, even if every retry falls between samples.
                    anchor.refused_pins();
                }
            })?;
            files.push(file);
        }
        Ok(files)
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        if self.selected != 0 {
            self.guard.anchor().release_pins(self.selected);
        }
    }
}
