//! Reject ambiguous components before allocation. The adapter additionally
//! checks each spelling against actual objects on the registered volume.

use alloc::{collections::BTreeSet, string::String, vec::Vec};

use super::FileIdentity;
use crate::store::StoreFailure;

/// Maximum targets per immutable base group or independently pinned selection.
pub const MAX_TARGETS: usize = 256;
/// Maximum directory traversal including the final file.
pub const MAX_DEPTH: usize = 32;
/// UTF-8 byte budget for an original relative path.
pub const MAX_PATH_BYTES: usize = 1024;
/// UTF-8 byte budget for one name.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// Independent storage budget for Unicode decomposition and case mapping.
pub const MAX_KEY_BYTES: usize = 4 * MAX_PATH_BYTES;

/// Every file a driver could modify must be included, even for a partial selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileKind {
    /// User data eligible for a read lease.
    Payload,
    /// Data needed at the edge of a selected range.
    Boundary,
    /// Intermediate bytes.
    Temporary,
    /// Driver metadata or resume data.
    Control,
    /// Hidden partial download.
    Hidden,
}

/// An untrusted relative name, preserved exactly for request replay.
#[derive(Clone, Eq, PartialEq)]
pub struct Target {
    /// Original UTF-8 components joined by a slash.
    pub path: String,
    /// Intended use of this file.
    pub kind: FileKind,
}

/// Physical result of preparing one file in a fresh container.
#[derive(Clone, Eq, PartialEq)]
pub struct Artifact {
    /// Original request entry.
    pub target: Target,
    /// Conservative comparison key with identical component boundaries.
    pub key: String,
    /// Object to revalidate before granting any handle.
    pub identity: FileIdentity,
}

/// Untrusted observations until validated under a live root. Paths are deliberately
/// excluded from diagnostics. Order matters because drivers address files by index.
#[derive(Clone, Eq, PartialEq)]
pub struct Manifest {
    /// Registered directory.
    pub root: FileIdentity,
    /// Fresh task-private child of the root.
    pub container: FileIdentity,
    /// All writable files in driver order.
    pub artifacts: Vec<Artifact>,
}

impl Target {
    /// Reject non-portable and traversing names before any I/O.
    pub fn check(&self) -> Result<(), StoreFailure> {
        if self.path.len() > MAX_PATH_BYTES
            || self.path.split('/').any(|c| c.len() > MAX_COMPONENT_BYTES)
        {
            return Err(StoreFailure::OutOfRange);
        }
        check_path(&self.path)
    }
}

pub(crate) fn portable(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && !path.split('/').any(|part| part.starts_with('.'))
        && !path.contains(['\u{061c}', '\u{200e}', '\u{200f}'])
        && !path
            .chars()
            .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        && Target {
            path: path.into(),
            kind: FileKind::Payload,
        }
        .check()
        .is_ok()
}

fn check_path(path: &str) -> Result<(), StoreFailure> {
    if path.len() > MAX_KEY_BYTES || path.split('/').count() > MAX_DEPTH {
        return Err(StoreFailure::OutOfRange);
    }
    for component in path.split('/') {
        if component.is_empty()
            || component.ends_with(['.', ' '])
            || component.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
            || component.chars().any(char::is_control)
            || device_name(component)
        {
            return Err(StoreFailure::Unauthorized);
        }
    }
    Ok(())
}

/// Whether the stem names a reserved Windows device, even with an extension.
pub fn device_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

impl Manifest {
    /// A single component derived from the container token, never user input.
    pub fn name(&self) -> String {
        alloc::format!("{:032x}", self.container.get())
    }

    /// Validate both exact and comparison paths. An ancestor is a conflict
    /// only at a component boundary. Repeated tokens cannot be admitted.
    pub fn check(&self) -> Result<(), StoreFailure> {
        if self.artifacts.is_empty() || self.artifacts.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange);
        }
        let mut objects = BTreeSet::from([self.root, self.container]);
        if objects.len() != 2 {
            return Err(StoreFailure::InvalidPlan);
        }
        for file in &self.artifacts {
            file.target.check()?;
        }
        check_keys_by(self.artifacts.iter().map(|a| a.target.path.as_str()))?;
        check_keys_by(self.artifacts.iter().map(|a| a.key.as_str()))?;
        for file in &self.artifacts {
            if !objects.insert(file.identity)
                || file.key.split('/').count() != file.target.path.split('/').count()
            {
                return Err(StoreFailure::InvalidPlan);
            }
        }
        Ok(())
    }
}

/// Check conservative comparison keys before touching the filesystem.
pub fn check_keys(keys: &[String]) -> Result<(), StoreFailure> {
    check_keys_by(keys.iter().map(String::as_str))
}

fn check_keys_by<'a>(keys: impl ExactSizeIterator<Item = &'a str>) -> Result<(), StoreFailure> {
    if keys.len() == 0 || keys.len() > MAX_TARGETS {
        return Err(StoreFailure::OutOfRange);
    }
    let mut paths = BTreeSet::new();
    for path in keys {
        check_path(path)?;
        if !paths.insert(path) {
            return Err(StoreFailure::InvalidPlan);
        }
    }
    for path in &paths {
        if path
            .match_indices('/')
            .any(|(n, _)| paths.contains(&path[..n]))
        {
            return Err(StoreFailure::InvalidPlan);
        }
    }
    Ok(())
}
