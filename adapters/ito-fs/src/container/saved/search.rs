//! Only a verified parent can supply a new leaf. Share its bounded cursor
//! across members, never their stamps, handles or output slots.

use super::{File, OpenMode, Output, Payload, Result, SavedFile, StoreFailure, identity, os};
use ito_ports::files::{MAX_COMPONENT_BYTES, MAX_PATH_BYTES};
use std::ffi::OsStr;
use unicode_normalization::UnicodeNormalization;

const SEARCH: usize = 4096;

struct Wanted<'a> {
    payload: &'a Payload,
    saved: &'a SavedFile,
    slot: Option<&'a mut Option<String>>,
}

impl<'a> Wanted<'a> {
    fn new(payload: &'a Payload, slot: &'a mut Option<String>) -> Result<Self> {
        let saved = payload.saved.as_ref().ok_or(StoreFailure::InvalidPlan)?;
        saved.check()?;
        Ok(Self {
            payload,
            saved,
            slot: Some(slot),
        })
    }

    fn prefix(&self) -> &str {
        let path = &self.saved.path;
        path.rfind('/').map_or("", |slash| &path[..=slash])
    }

    fn verify(&self, output: &Output<'_>, path: &str) -> Result<File> {
        let file = output.open(
            path,
            self.payload.file_id,
            &self.payload.artifact,
            self.saved,
            OpenMode::Audit,
        )?;
        if identity(&file)?.inode() != self.saved.inode {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(file)
    }

    fn spelling(
        &self,
        output: &Output<'_>,
        name: &OsStr,
        require_complete: bool,
    ) -> Result<String> {
        let leaf = name
            .to_str()
            .filter(|n| !n.contains('/'))
            .ok_or(StoreFailure::Unauthorized)?;
        let path = format!("{}{leaf}", self.prefix());
        // Decomposition by the filesystem can expand a valid UTF-8 name.
        // Never open that oversized spelling or substitute a case alias.
        if (leaf.len() > MAX_COMPONENT_BYTES || path.len() > output.anchor.payload_bytes)
            && self.saved.path.nfd().eq(path.nfd())
        {
            return Ok(self.saved.path.clone());
        }
        if require_complete && (leaf.len() > MAX_COMPONENT_BYTES || path.len() > MAX_PATH_BYTES) {
            return Err(StoreFailure::OutOfRange);
        }
        SavedFile::check_path(&path).map_err(|_| StoreFailure::Unauthorized)?;
        if path.encode_utf16().count() > output.anchor.payload_units() {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(path)
    }

    fn candidate(&self, output: &Output<'_>, name: &OsStr) -> Result<String> {
        let path = self.spelling(output, name, false)?;
        self.verify(output, &path)?;
        Ok(path)
    }

    // A complete inventory already holds the stamped original parent.
    // Refuse a matching entry we cannot inspect. Only after opening the
    // exact object can a different stamp establish file number reuse.
    fn inspect(&mut self, output: &Output<'_>, parent: &File, name: &OsStr) -> Result<()> {
        let path = self.spelling(output, name, true)?;
        let leaf = path.rsplit('/').next().ok_or(StoreFailure::InvalidPlan)?;
        let file = os::open_file(parent, leaf, OpenMode::Audit)?;
        if identity(&file)?.inode() != self.saved.inode {
            return Err(StoreFailure::Unauthorized);
        }
        let stamp = output.file_stamp(
            parent,
            self.payload.file_id,
            &self.payload.artifact,
            self.saved.identity,
        )?;
        self.accept(stamp.verify(&file).map(|()| path))
    }

    fn original(&self, output: &Output<'_>) -> Result<String> {
        let _file = self.verify(output, &self.saved.path)?;
        #[cfg(windows)]
        {
            // Even a short-name alias can still resolve to the right object.
            let name = os::stored_name(&_file)?;
            if self.saved.path.rsplit('/').next() != name.to_str() {
                return self.candidate(output, &name);
            }
        }
        Ok(self.saved.path.clone())
    }

    fn accept(&mut self, path: Result<String>) -> Result<()> {
        let slot = self.slot.take().ok_or(StoreFailure::InvalidPlan)?;
        *slot = match path {
            Ok(path) => Some(path),
            Err(StoreFailure::Unauthorized) => None,
            Err(error) => return Err(error),
        };
        Ok(())
    }
}

impl Output<'_> {
    pub(super) fn locate(&self, payload: &Payload) -> Result<String> {
        let mut path = None;
        let mut member = Wanted::new(payload, &mut path)?;
        match member.original(self) {
            Err(StoreFailure::Unauthorized) => {
                self.search(std::slice::from_mut(&mut member), false)?
            }
            result => return result,
        }
        path.ok_or(StoreFailure::Unauthorized)
    }

    pub(super) fn locations(&self, files: &[Payload]) -> Result<Vec<Option<String>>> {
        self.lookup(files, false)
    }

    pub(super) fn lookup(
        &self,
        files: &[Payload],
        require_complete: bool,
    ) -> Result<Vec<Option<String>>> {
        let mut names = vec![None; files.len()];
        let mut pending = Vec::new();
        for (payload, slot) in files.iter().zip(&mut names) {
            let member = Wanted::new(payload, slot)?;
            if cfg!(windows) || require_complete {
                match member.original(self) {
                    Ok(path) => {
                        let mut resolved = member;
                        resolved.accept(Ok(path))?;
                        continue;
                    }
                    Err(StoreFailure::Unauthorized) => (),
                    Err(error) => return Err(error),
                }
            }
            pending.push(member);
        }
        // Unix needs the directory spelling even when a case-only rename
        // still resolves by the original name. Check those names only once.
        pending.sort_unstable_by(|a, b| {
            a.prefix()
                .cmp(b.prefix())
                .then_with(|| a.saved.inode.cmp(&b.saved.inode))
        });
        for group in pending.chunk_by_mut(|a, b| a.prefix() == b.prefix()) {
            self.search(group, require_complete)?;
            #[cfg(unix)]
            for member in group.iter_mut().filter(|m| m.slot.is_some()) {
                // A valid original beyond the search budget is still usable.
                member.accept(member.original(self))?;
            }
        }
        Ok(names)
    }

    fn search(&self, group: &mut [Wanted<'_>], require_complete: bool) -> Result<()> {
        let first = group.first().ok_or(StoreFailure::InvalidPlan)?;
        let parent = match self.parent(&first.saved.path) {
            Ok((parent, _, token)) => {
                if require_complete && group.iter().any(|member| member.saved.parent != token) {
                    return Err(StoreFailure::Unauthorized);
                }
                parent
            }
            Err(StoreFailure::Unauthorized) if !require_complete => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut remaining = group.len();
        #[cfg(test)]
        super::tests::search::scanning();
        let mut left = SEARCH;
        os::entries(
            &parent,
            SEARCH + usize::from(require_complete),
            |name, inode| {
                left = left.checked_sub(1).ok_or(StoreFailure::QuotaExceeded)?;
                let start = group.partition_point(|m| m.saved.inode < inode);
                if group
                    .get(start)
                    .is_none_or(|m| m.saved.inode != inode || m.slot.is_none())
                {
                    return Ok(false);
                }
                // Reuse after unlink can put several claims under this number.
                // Each is authorized independently, at most once.
                for member in group[start..]
                    .iter_mut()
                    .take_while(|m| m.saved.inode == inode)
                {
                    if require_complete {
                        member.inspect(self, &parent, name)?;
                    } else {
                        member.accept(member.candidate(self, name))?;
                    }
                    remaining = remaining.checked_sub(1).ok_or(StoreFailure::InvalidPlan)?;
                }
                Ok(remaining == 0)
            },
        )
    }
}
