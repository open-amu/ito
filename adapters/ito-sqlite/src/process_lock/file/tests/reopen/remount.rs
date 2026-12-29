//! The Linux supervisor moves the image between loop devices while a
//! registered process lacking its descriptor is still waiting on stdin.

use super::*;
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

fn compare_snapshot(source: &Path, snapshot: &Path) -> Result<()> {
    let identity = |path: &Path| ito_volume_sys::volume_id(&File::open(path)?);
    let a = identity(source)?;
    let b = identity(snapshot)?;
    assert_eq!(a.uuid(), b.uuid());
    assert!(a.subvolume().is_some() && b.subvolume().is_some());
    assert_ne!(a.subvolume(), b.subvolume());
    for name in ["dead.db", "dead.db.ito-life"] {
        let original = source.join(name);
        let copy = snapshot.join(name);
        assert_eq!(original.metadata()?.ino(), copy.metadata()?.ino());
        assert_eq!(fs::read(original)?, fs::read(copy)?);
    }
    let (store, lock) = ProcessLock::open(&snapshot.join("dead.db"), None, Fixed)?;
    assert!(!proof(&store, &lock)?, "snapshot inherited exit proof");
    store.close()?;
    lock.cancel_startup()
}

#[test]
fn only_the_original_volume_can_recover_a_killed_owner_after_remount() -> Result<()> {
    let Some(location) = env::var_os("ITO_REMOUNT_PROFILES") else {
        return Ok(());
    };
    assert_eq!(env::var("ITO_REMOUNT_PROOF").as_deref(), Ok("1"));
    let source = PathBuf::from(location);
    let dead = source.join("dead.db");
    let live = source.join("live.db");
    let record = source.join("live.db.ito-life");
    killed(&dead, "ITO_REMOUNT_PROOF", || Ok(()))?;
    // A normal Linux unmount needs every descriptor closed. Use the
    // original process, boot and start time across this deliberate loss.
    killed(&live, "ITO_TEST_LOSE_DESCRIPTOR", || {
        let saved = fs::read(&record)?;
        assert!(!saved.is_empty());
        println!("\nREADY FOR REMOUNT");
        io::stdout().flush()?;
        let mut reply = [0];
        io::stdin().read_exact(&mut reply)?;
        assert_eq!(reply, [1]);
        if let Some(copy) = env::var_os("ITO_REMOUNT_SNAPSHOT") {
            compare_snapshot(&source, Path::new(&copy))?;
        }
        recovered(&dead)?;
        File::open(&record)?.try_lock().expect("lock really lost");
        for result in [
            ProcessLock::open(&live, None, Fixed).map(|_| ()),
            SqliteStore::open(&live, None, Fixed).map(|_| ()),
        ] {
            assert!(matches!(result, Err(StoreError::Busy)), "{result:?}");
        }
        assert_eq!(fs::read(&record)?, saved);
        Ok(())
    })?;
    recovered(&live)
}
