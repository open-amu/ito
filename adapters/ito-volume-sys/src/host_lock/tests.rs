//! Simulate a fork without invoking Rust in a multithreaded post-fork child.

use super::*;

#[test]
fn a_forked_copy_cannot_unlock_the_owner_or_a_later_holder() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("registration");
    let owner = HostLock::acquire(File::create(&path)?).expect("parent");
    let alias = owner.file().try_clone()?;
    drop(HostLock {
        file: owner.file().try_clone()?,
        owner: Some(0),
    });
    let open = || HostLock::acquire(File::open(&path).expect("existing"));
    assert!(matches!(open(), Err(TryLockError::WouldBlock)));
    drop(owner);
    let next = open().expect("handoff");
    drop(alias);
    assert!(matches!(open(), Err(TryLockError::WouldBlock)));
    drop(next);
    drop(open().expect("returned"));
    Ok(())
}

#[test]
fn an_unapproved_handoff_waits_for_all_copies() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lifetime");
    let owner = HostLock::acquire(File::create(&path)?).expect("owner");
    let inherited = owner.file().try_clone()?;
    owner.close_without_unlock();
    assert!(matches!(
        File::open(&path)?.try_lock(),
        Err(TryLockError::WouldBlock)
    ));
    drop(inherited);
    File::open(path)?.try_lock().expect("last reference gone");
    Ok(())
}
