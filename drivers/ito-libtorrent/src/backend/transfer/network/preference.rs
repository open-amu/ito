//! A grant may change request order only within its installed selection.
//! Check the picker again on the first physical observation of each send.

use super::{Live, ManagedWrite, Result, Route};
use crate::DriverError;
use ito_domain::Selection;
use ito_ports::files::FilePreference;

fn slots(selection: &Selection, first: &FilePreference) -> Result<Vec<u8>> {
    let layout = selection.manifest();
    let mut flags = vec![0; layout.slot_count()];
    for file in first
        .files(selection.files())
        .map_err(|_| DriverError::Invalid)?
    {
        let selected = layout.file(file).map_err(|_| DriverError::Invalid)?;
        flags[selected.driver_index()] = 1;
    }
    Ok(flags)
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn apply_preference(&mut self, first: FilePreference) -> Result<()> {
        let installed = self.installed.as_ref();
        // Native select clears ranks, including after a forced recheck.
        self.preference = self
            .preference
            .take()
            .filter(|(key, _)| installed.is_some_and(|selection| selection.key() == *key));
        if self.preference.is_none() && first == FilePreference::default() {
            return Ok(());
        }
        let selection = installed.ok_or(DriverError::Unauthorized)?;
        let flags = slots(selection, &first)?;
        let desired = (selection.key(), first);
        if self.preference.as_ref() == Some(&desired) {
            if !self.native.inspect_preferences(&flags)? {
                return Err(DriverError::Native);
            }
        } else {
            self.authority = None;
            self.native.prefer_files(&flags)?;
            self.preference = Some(desired);
        }
        Ok(())
    }

    pub(super) fn verify_preference(&mut self) -> Result<()> {
        let Route::Installed {
            action, verified, ..
        } = &self.route
        else {
            return Ok(());
        };
        let Some((key, first)) = &self.preference else {
            return if action.transfer.first == FilePreference::default() {
                Ok(())
            } else {
                Err(DriverError::Native)
            };
        };
        let selection = self.installed.as_ref().ok_or(DriverError::Unauthorized)?;
        if selection.key() != *key || *first != action.transfer.first {
            return Err(DriverError::Native);
        }
        if !verified && !self.native.inspect_preferences(&slots(selection, first)?)? {
            return Err(DriverError::Native);
        }
        if *first == FilePreference::default() {
            self.preference = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId};
    const COUNT: usize = 8193;

    #[test]
    fn canonical_positions_skip_padding_and_unselected_slots_even_at_capacity() {
        let id = |n| FileId::new(n).expect("file");
        let key = ManifestId::new(1).expect("manifest");
        let mut entries = vec![LayoutEntry::Padding { bytes: 1 }];
        let last = u64::try_from(COUNT).expect("file limit");
        let files: Vec<_> = (1..=last).map(id).collect();
        for n in (1..=last + 1).rev() {
            entries.push(LayoutEntry::Payload {
                file_id: id(n),
                bytes: 1,
            });
        }
        let layout = FileManifest::new(key, 4, &entries).expect("manifest");
        let choice = Selection::new(&layout, key, &files).expect("choice");
        let first = FilePreference::new(choice.files(), &[id(last), id(1)]).expect("preference");
        let mut expected = vec![0; entries.len()];
        expected[2] = 1;
        expected[COUNT + 1] = 1;
        assert_eq!(slots(&choice, &first), Ok(expected));
        let smaller = Selection::new(&layout, key, &files[..COUNT - 1]).expect("smaller");
        assert_eq!(slots(&smaller, &first), Err(DriverError::Invalid));
    }
}
