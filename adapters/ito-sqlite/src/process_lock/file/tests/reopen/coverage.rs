//! An unchanged inode cannot repair broken coverage. Conversely, returning
//! an unused reservation must not discard proof of an earlier death.

use super::*;
use std::fs;

fn mark(path: &Path) -> Result<Option<record::Mark>> {
    Ok(rusqlite::Connection::open(path)?
        .query_row("SELECT mark FROM process_lock", [], |row| row.get(0))?)
}

fn excluded(path: &Path) -> Result<()> {
    let (store, lock) = ProcessLock::open(path, None, Fixed)?;
    assert!(!proof(&store, &lock)?, "unexpected proof");
    store.close()?;
    lock.cancel_startup()
}

#[test]
fn the_same_process_cannot_reopen_after_losing_its_descriptor() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    // Parallel crash tests can fork with a reference to our open file description
    // until exec. Isolate creation, last close and the same-PID reopen together.
    #[cfg(unix)]
    if env::var_os("ITO_TEST_SAME_OWNER").is_none() {
        const TEST: &str = "process_lock::file::tests::reopen::coverage::the_same_process_cannot_reopen_after_losing_its_descriptor";
        let child = Command::new(env::current_exe()?)
            .args(["--exact", TEST, "--nocapture"])
            .env("ITO_TEST_SAME_OWNER", "1")
            .output()?;
        let report = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && report.lines().any(|line| line == "SAME OWNER"),
            "{report}{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("same.db");
    let (store, lock) = ProcessLock::create(&path, Fixed)?;
    store.close()?;
    #[cfg(unix)]
    let inherited = lock.with_owner(|owner| Ok(owner.file.descriptor()?.try_clone()?))?;
    drop(lock.held.lock().expect("owner").take().expect("held"));
    let sidecar = path.with_extension("db.ito-life");
    let saved = fs::read(&sidecar)?;
    #[cfg(unix)]
    {
        assert!(matches!(
            File::open(&sidecar)?.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(inherited);
    }
    File::open(&sidecar)?.try_lock().expect("no kernel lock");
    assert!(matches!(
        ProcessLock::open(&path, None, Fixed),
        Err(StoreError::Busy)
    ));
    assert_eq!(fs::read(sidecar)?, saved);
    #[cfg(unix)]
    println!("\nSAME OWNER");
    Ok(())
}

#[test]
fn a_cancelled_startup_keeps_the_mark_and_prior_coverage_across_two_reopens() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("cancel.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let original = mark(&path)?.expect("paired");
    for _ in 0..2 {
        recovered(&path)?;
        assert_eq!(mark(&path)?, Some(original));
    }
    Ok(())
}

#[test]
#[cfg(target_os = "macos")]
fn a_pid_now_owned_by_launchd_preserves_exit_proof_across_reopens() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("reused.db");
    let owner = ito_process_sys::ProcessIdentity {
        pid: 1,
        ..ito_process_sys::ProcessIdentity::current().expect("process")
    };
    let saved = bound_with_owner(&path, owner)?;
    for _ in 0..2 {
        recovered(&path)?;
        assert_eq!(mark(&path)?, Some(saved));
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_reused_pid_retains_coverage_but_an_unknown_owner_loses_it_permanently() -> Result<()> {
    use ito_process_sys::ProcessIdentity;
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let now = ProcessIdentity::current().expect("caller");
    for (previous, gone) in [
        (
            ProcessIdentity {
                start: now.start ^ (1 << 32),
                ..now
            },
            true,
        ),
        (ProcessIdentity { start: 0, ..now }, false),
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("observed.db");
        let saved = bound_with_owner(&path, previous)?;
        for _ in 0..2 {
            if gone {
                recovered(&path)?;
            } else {
                excluded(&path)?;
            }
            assert_eq!(mark(&path)? == Some(saved), gone);
        }
    }
    Ok(())
}

#[test]
#[cfg(unix)]
fn an_unknown_owner_without_disk_identity_cannot_pass_coverage_to_a_later_open() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let owner = ito_process_sys::ProcessIdentity::current().expect("process");
    for other in [
        ito_process_sys::ProcessIdentity {
            pid_namespace: owner.pid_namespace ^ 1,
            ..owner
        },
        ito_process_sys::ProcessIdentity {
            boottime_offset_ns: owner.boottime_offset_ns ^ 1,
            ..owner
        },
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("unknown.db");
        let saved = bound_with_owner(&path, other)?;
        excluded(&path)?;
        assert_ne!(mark(&path)?, Some(saved));
        excluded(&path)?;
    }
    Ok(())
}

fn bound_with_owner(path: &Path, owner: ito_process_sys::ProcessIdentity) -> Result<record::Mark> {
    killed(path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let (store, lock) = ProcessLock::open(path, None, Fixed)?;
    let history = store.history();
    store.close()?;
    lock.cancel_startup()?;
    let saved = mark(path)?.expect("paired");
    let file = File::options()
        .read(true)
        .write(true)
        .open(path.with_extension("db.ito-life"))?;
    let binding = identity::Pair::read(path, &file)?
        .binding(&identity::directory(path)?, history)?
        .expect("known volume");
    let record = record::Record::new(0, saved, binding, owner, None);
    record.write(&file)?;
    Ok(saved)
}

#[test]
fn a_free_second_open_cannot_attest_even_with_a_complete_unchanged_stamp() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("independent.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
    assert!(proof(&store, &lock)?);
    lock.with_owner(|owner| Ok(owner.file.descriptor()?.unlock()?))?;
    assert!(!proof(&store, &lock)?, "second open did not conflict");
    store.close()?;
    lock.cancel_startup()
}

#[test]
fn replacing_either_file_or_both_does_not_transfer_coverage() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for (copy_db, copy_lock) in [(true, true), (true, false), (false, true)] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("copy.db");
        killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
        for (copy, name) in [
            (copy_db, path.clone()),
            (copy_lock, path.with_extension("db.ito-life")),
        ] {
            if copy {
                let old = name.with_extension(if name == path { "old-db" } else { "old-lock" });
                fs::rename(&name, &old)?;
                fs::copy(&old, &name)?;
                assert_eq!(fs::read(&name)?, fs::read(&old)?);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    assert_ne!(name.metadata()?.ino(), old.metadata()?.ino());
                }
                #[cfg(windows)]
                {
                    use ito_winfs_sys::handles::identity;
                    assert_ne!(identity(&File::open(name)?)?, identity(&File::open(old)?)?);
                }
            }
        }
        let prior = mark(&path)?;
        excluded(&path)?;
        assert_ne!(mark(&path)?, prior);
        excluded(&path)?;
    }
    Ok(())
}

#[test]
fn hiding_the_sidecar_during_an_ordinary_open_cannot_preserve_a_mark() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("ordinary.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    let sidecar = path.with_extension("db.ito-life");
    let hidden = path.with_extension("old-lock");
    fs::rename(&sidecar, &hidden)?;
    SqliteStore::open(&path, None, Fixed)?.close()?;
    assert_eq!(mark(&path)?, None);
    fs::rename(&hidden, &sidecar)?;
    excluded(&path)
}

#[test]
fn unsupported_volume_opens_without_proof_but_io_failure_refuses_open() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    if let Some(name) = env::var_os(PATH) {
        let path = Path::new(&name);
        match env::var("ITO_TEST_VOLUME").expect("scenario").as_str() {
            "unsupported" => return excluded(path),
            "io" => assert!(
                matches!(ProcessLock::open(path,None,Fixed),Err(StoreError::Io(e)) if e.kind()==ErrorKind::PermissionDenied)
            ),
            _ => panic!("wrong case"),
        }
        return Ok(());
    }
    for mode in ["io", "unsupported"] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("query.db");
        killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
        let success = Command::new(env::current_exe()?)
            .arg("unsupported_volume_opens_without_proof_but_io_failure_refuses_open")
            .env(PATH, &path)
            .env("ITO_TEST_VOLUME", mode)
            .output()?;
        let report = String::from_utf8_lossy(&success.stdout);
        assert!(
            success.status.success() && report.contains("1 passed"),
            "{report}"
        );
        if mode == "io" {
            recovered(&path)?;
        } else {
            assert_eq!(mark(&path)?, None);
            excluded(&path)?;
        }
    }
    Ok(())
}

#[test]
fn a_different_database_cannot_use_an_intact_lock_record() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let other = dir.path().join("other.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    killed(&other, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    fs::rename(other, &path)?;
    excluded(&path)
}

#[test]
#[cfg(unix)]
fn losing_either_name_or_the_synced_record_during_use_prevents_issuance() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    for target in ["lock", "database", "record"] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("live.db");
        killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
        let (store, lock) = ProcessLock::open(&path, None, Fixed)?;
        assert!(proof(&store, &lock)?);
        let sidecar = path.with_extension("db.ito-life");
        let name = if target == "database" {
            &path
        } else {
            &sidecar
        };
        let old = dir.path().join("old");
        if target == "record" {
            fs::copy(name, &old)?;
            fs::write(name, b"torn")?;
        } else {
            fs::rename(name, &old)?;
            fs::copy(&old, name)?;
        }
        assert!(lock.check().is_err(), "{target}");
        assert!(!proof(&store, &lock)?, "{target}");
        if target == "record" {
            fs::copy(&old, name)?;
        } else {
            fs::rename(&old, name)?;
        }
        store.close()?;
        lock.cancel_startup()?;
    }
    Ok(())
}

#[test]
fn a_record_ahead_of_the_database_cannot_extend_coverage() {
    if !ProcessLock::is_supported() {
        return;
    }
    let owner = ito_process_sys::ProcessIdentity::current().expect("current owner");
    let record = record::Record::new(10, [1; 16], [2; 32], owner, None);
    assert_eq!(record.continued([1; 16], [2; 32], 9), None);
    assert_eq!(record.continued([1; 16], [2; 32], 10), Some(10));
}
