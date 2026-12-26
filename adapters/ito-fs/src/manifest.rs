//! Validate the whole tree before allocating. Failed preparations never
//! authorize an existing path or remove a partially created container.

use std::fs::File;

use ito_ports::{
    files::{Artifact, MAX_TARGETS, Manifest, Target, check_keys},
    store::StoreFailure,
};
use unicode_normalization::UnicodeNormalization;

#[cfg(test)]
mod tests;

use crate::{
    Result, guard,
    os::{
        check_identity, check_private, create_artifact, create_directory, directory, entry_exists,
        identity, reopen_directory, sync_directory, sync_file,
    },
    root::Anchor,
    stamp::{self, Stamp},
};

fn key(path: &str) -> String {
    path.nfd().flat_map(char::to_lowercase).nfd().collect()
}

// This stricter comparison applies only to new admissions. Persisted keys
// and replayed manifests must keep their original spelling and validation.
fn collision_key(path: &str) -> Result<String> {
    for component in path.split('/') {
        let stem = component.split('.').next().unwrap_or_default().trim_end();
        if stem.eq_ignore_ascii_case("COM0") || stem.eq_ignore_ascii_case("LPT0") {
            return Err(StoreFailure::Unauthorized);
        }
    }
    Ok(path
        .nfd()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfd()
        .collect())
}

fn preflight(targets: &[Target]) -> Result<Vec<String>> {
    if targets.len() > MAX_TARGETS {
        return Err(StoreFailure::OutOfRange);
    }
    let mut keys = Vec::with_capacity(targets.len());
    let mut collisions = Vec::with_capacity(targets.len());
    for target in targets {
        target.check()?;
        keys.push(key(&target.path));
        collisions.push(collision_key(&target.path)?);
    }
    check_keys(&keys)?;
    check_keys(&collisions)?;
    Ok(keys)
}

pub(super) fn validate(manifest: &Manifest) -> Result<()> {
    manifest.check()?;
    if manifest
        .artifacts
        .iter()
        .any(|file| file.key != key(&file.target.path))
    {
        return Err(StoreFailure::InvalidPlan);
    }
    Ok(())
}

pub(super) fn checked_keys(_anchor: &Anchor, targets: &[Target]) -> Result<Vec<String>> {
    let keys = preflight(targets)?;
    #[cfg(windows)]
    for target in targets {
        _anchor.check_target(target)?;
    }
    Ok(keys)
}

pub(super) fn prepare(anchor: &Anchor, targets: &[Target]) -> Result<Manifest> {
    let keys = checked_keys(anchor, targets)?;
    let root = anchor.verified_root()?;
    let token = stamp::issue()?;
    let name = format!("{:032x}", token.get());
    create_directory(root, &name)?;
    let container = directory(root, name.as_ref())?;
    check_private(&container, identity(root)?.device())?;
    Stamp::container(anchor.token(), &name).install(&container)?;
    sync_directory(&container)?;
    let mut artifacts = Vec::with_capacity(targets.len());
    for (index, (target, key)) in targets.iter().zip(keys).enumerate() {
        let (parent, leaf) = resolve(&container, target, Parents::Create)?;
        let file = create_artifact(&parent, leaf, target.kind)?;
        let artifact = Artifact {
            target: target.clone(),
            key,
            identity: stamp::issue()?,
        };
        Stamp::artifact(&name, targets.len(), index, &artifact).install(&file)?;
        sync_file(&file)?;
        sync_directory(&parent)?;
        artifacts.push(artifact);
    }
    let manifest = Manifest {
        root: anchor.token(),
        container: token,
        artifacts,
    };
    validate(&manifest)?;
    guard::create(root, &manifest)?;
    check_identity(
        &directory(anchor.verified_root()?, name.as_ref())?,
        identity(&container)?,
    )?;
    Ok(manifest)
}

pub(super) enum Parents {
    Create,
    Existing,
}

pub(super) fn resolve<'a>(
    container: &File,
    target: &'a Target,
    parents: Parents,
) -> Result<(File, &'a str)> {
    // Both preflight and validate reject dot components and embedded separators.
    let device = identity(container)?.device();
    let mut parent = reopen_directory(container)?;
    let mut names = target.path.split('/').peekable();
    while let Some(name) = names.next() {
        if names.peek().is_none() {
            return Ok((parent, name));
        }
        match parents {
            Parents::Create if !entry_exists(&parent, name)? => create_directory(&parent, name)?,
            Parents::Create | Parents::Existing => {}
        }
        parent = directory(&parent, name.as_ref())?;
        check_private(&parent, device)?;
    }
    Err(StoreFailure::InvalidPlan)
}
