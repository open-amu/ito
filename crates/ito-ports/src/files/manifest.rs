//! Reject ambiguous components before allocation. The adapter additionally
//! checks each spelling against actual objects on the registered volume.

use alloc::{collections::BTreeSet, string::String, vec::Vec};

use crate::store::StoreFailure;

/// Maximum number of file handles a single writer can pin.
pub const MAX_TARGETS: usize = 256;
/// Maximum directory traversal including the final file.
pub const MAX_DEPTH: usize = 32;
/// UTF-8 byte budget for an original relative path.
pub const MAX_PATH_BYTES: usize = 1024;
/// UTF-8 byte budget for one name.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// Independent storage budget for Unicode decomposition and case mapping.
pub const MAX_KEY_BYTES: usize = 4 * MAX_PATH_BYTES;

/// Physical identity within the authorized volume. Neither component is a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct FileIdentity {
    /// Device or volume identifier, persisted without signed conversion.
    pub device: u64,
    /// File or directory object number.
    pub inode: u64,
}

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
    /// Lowercase hexadecimal encoding of the random container token.
    pub name: String,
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

fn device_name(component: &str) -> bool {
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
    /// Validate both exact and comparison paths. An ancestor is a conflict
    /// only at a component boundary. File identity also catches hard links.
    pub fn check(&self) -> Result<(), StoreFailure> {
        if self.artifacts.is_empty() || self.artifacts.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange);
        }
        if self.name.len() != 32
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.root == self.container
            || self.root.device != self.container.device
        {
            return Err(StoreFailure::InvalidPlan);
        }
        let mut objects = BTreeSet::from([self.root, self.container]);
        for file in &self.artifacts {
            file.target.check()?;
        }
        check_keys_by(self.artifacts.iter().map(|a| a.target.path.as_str()))?;
        check_keys_by(self.artifacts.iter().map(|a| a.key.as_str()))?;
        for file in &self.artifacts {
            if file.identity.device != self.root.device
                || !objects.insert(file.identity)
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
